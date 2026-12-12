//! Round 2, identity: the license routes take their master admin from the
//! session, as `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`
//! does (`ee/Server/LicenseServer`, `ee/Server/License/API/LicenseClientAPI.ts`),
//! never from an `x-master-admin` header the client writes.

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_cache::LocalCacheBackend;
use ou_ee::license::{
    build_license_client_router, build_license_server_router, InMemoryLicenseInputsLoader,
    LicenseApiState, LicenseInputs, LicenseProvider, LicenseServerRateLimiter,
    ManagedLicenseRecord, TrustedLicenseKeyRing,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INSTANCE: &str = "6f1c2b9e-0c55-4e0e-9a3d-3f6f8a1b2c4d";
const FORGED: Header = ("x-master-admin", "true");

fn license_state(
    is_billing_enabled: bool,
) -> Result<Arc<LicenseApiState>, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "pkcs8")?;
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "key pair")?;
    let record = ManagedLicenseRecord {
        id: "id-K".to_string(),
        license_key: "K".to_string(),
        company_name: "Acme".to_string(),
        user_limit: Some(10),
        is_evaluation: false,
        features: vec!["*".to_string()],
        expires_at: Utc::now() + ChronoDuration::days(30),
        can_be_white_labelled: false,
        instances: BTreeMap::new(),
        portal_tokens: HashMap::new(),
        activity_log: Vec::new(),
    };
    Ok(Arc::new(LicenseApiState {
        is_billing_enabled,
        provider: Arc::new(LicenseProvider::new(
            Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
            TrustedLicenseKeyRing::empty(),
        )),
        signing_key: Some(Arc::new(key)),
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(10_000)),
            10_000_000,
        )),
        licenses: RwLock::new(HashMap::from([("id-K".to_string(), record)])),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    }))
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    headers: &[Header],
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

fn refused(message: &str) -> Value {
    json!({ "message": message })
}

#[tokio::test]
async fn an_offline_token_is_minted_only_for_a_signed_in_master_admin() -> TestResult {
    let ids = Identities::new();
    let state = license_state(true)?;
    let router = build_license_server_router(Arc::clone(&state), ids.auth());
    let mint = |headers: Vec<Header>| {
        let router = router.clone();
        async move {
            send(
                &router,
                Method::POST,
                "/enterprise-license/id-K/offline-token",
                &headers,
                Some(json!({ "instanceId": INSTANCE })),
            )
            .await
        }
    };

    // Nobody signed in, whatever the request says of itself.
    let no_session = refused("Unauthorized: Access token is required.");
    assert_eq!(
        mint(vec![]).await?,
        (StatusCode::UNAUTHORIZED, no_session.clone())
    );
    assert_eq!(
        mint(vec![FORGED]).await?,
        (StatusCode::UNAUTHORIZED, no_session)
    );

    // Signed in, but not as a master admin: the header changes nothing.
    let not_admin = refused("Unauthorized: Only master admins can perform this action.");
    let user = ids.user()?;
    assert_eq!(
        mint(vec![user, FORGED]).await?,
        (StatusCode::UNPROCESSABLE_ENTITY, not_admin)
    );

    // A token that is no session, and a blocked master admin.
    assert_eq!(
        mint(vec![("authorization", "Bearer not-a-session")]).await?,
        (
            StatusCode::UNAUTHORIZED,
            refused("Unauthorized: Invalid or expired access token.")
        )
    );
    ids.resolver().block_user("blocked-admin");
    let blocked = ids.session_of("blocked-admin", true)?;
    assert_eq!(
        mint(vec![blocked]).await?,
        (
            StatusCode::UNAUTHORIZED,
            refused("Your account has been blocked. Please contact your administrator.")
        )
    );
    assert!(state
        .licenses
        .read()
        .get("id-K")
        .is_some_and(|license| license.activity_log.is_empty()));

    let (status, body) = mint(vec![ids.master_admin()?]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body["licenseToken"].is_string());
    Ok(())
}

#[tokio::test]
async fn the_other_operator_routes_refuse_a_master_admin_header_without_a_session() -> TestResult {
    let ids = Identities::new();
    let router = build_license_server_router(license_state(true)?, ids.auth());
    let admin = ids.master_admin()?;
    for (method, action) in [
        (Method::GET, "active-usage"),
        (Method::POST, "send-license-email"),
        (Method::POST, "revoke-page-links"),
    ] {
        let path = format!("/enterprise-license/id-K/{action}");
        let (status, _) = send(&router, method.clone(), &path, &[FORGED], None).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{action}");
        let (status, _) = send(&router, method, &path, &[admin], None).await?;
        assert_eq!(status, StatusCode::OK, "{action}");
    }
    Ok(())
}

#[tokio::test]
async fn the_license_client_is_set_and_refreshed_only_by_a_signed_in_master_admin() -> TestResult {
    let ids = Identities::new();
    let router = build_license_client_router(license_state(false)?, ids.auth());
    let body = || Some(json!({ "licenseKey": "K1" }));
    for (path, body) in [
        ("/global-config/license", body()),
        ("/global-config/license/refresh", None),
    ] {
        let (status, refusal) = send(&router, Method::POST, path, &[FORGED], body.clone()).await?;
        assert_eq!(
            (status, refusal),
            (
                StatusCode::UNAUTHORIZED,
                refused("Unauthorized: Access token is required.")
            ),
            "{path}"
        );
        let (status, _) = send(&router, Method::POST, path, &[ids.master_admin()?], body).await?;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn the_public_license_routes_still_need_no_session() -> TestResult {
    let ids = Identities::new();
    let router = build_license_server_router(license_state(true)?, ids.auth());
    let (status, body) = send(
        &router,
        Method::POST,
        "/enterprise-license/validate",
        &[],
        Some(json!({ "licenseKey": "K", "instanceId": INSTANCE })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}
