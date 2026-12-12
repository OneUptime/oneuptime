//! Behaviour of `ou_ee::marketplace`: cloud marketplace and Vercel routes,
//! webhook signatures, the self-hosted configuration, usage job and license.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, sign_vercel_webhook_payload,
    verify_vercel_webhook_signature, CloudMarketplaceState,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn marketplace_state(billing_enabled: bool, vercel_configured: bool) -> Arc<CloudMarketplaceState> {
    Arc::new(CloudMarketplaceState {
        is_billing_enabled: billing_enabled,
        public_origin: "https://oneuptime.example".to_string(),
        microsoft_sign_in_configured: true,
        aws_events_secret: "aws-events-secret".to_string(),
        azure_webhook_bearer: "azure-bearer".to_string(),
        gcp_events_bearer: "gcp-bearer".to_string(),
        vercel_configured,
        vercel_oidc_token: "vercel-oidc".to_string(),
        vercel_webhook_secret: "vercel-client-secret".to_string(),
        require_two_factor_for_master_admins: true,
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::from([(
            "proj-1".to_string(),
            json!({"projectId": "proj-1", "items": [{"month": "2026-11", "totalInUSD": 12}]}),
        )])),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    })
}

async fn send(
    app: &Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, body))
}

fn request(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    if !body.is_empty() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    req.body(Body::from(body.to_string()))
}

#[tokio::test]
async fn marketplace_usage_is_read_by_owners_admins_and_billing_roles() -> TestResult {
    // PROJECT_USAGE_READ_PERMISSIONS in Common/Utils/Project/ProjectBilling.ts.
    let app = build_cloud_marketplace_api_router(marketplace_state(true, false));
    for permission in [
        "ProjectOwner",
        "ProjectAdmin",
        "ManageProjectBilling",
        "BillingAdmin",
        "BillingMember",
        "BillingViewer",
    ] {
        let (status, body) = send(
            &app,
            request(
                Method::GET,
                "/marketplace/usage",
                &[
                    ("x-project-permissions", permission),
                    ("projectid", "proj-1"),
                ],
                "",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{permission}");
        assert_eq!(body["projectId"], "proj-1");
    }
    for permission in ["ProjectMember", "ReadProjectBilling", "Viewer"] {
        let (status, _) = send(
            &app,
            request(
                Method::GET,
                "/marketplace/usage",
                &[
                    ("x-project-permissions", permission),
                    ("projectid", "proj-1"),
                ],
                "",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{permission}");
    }
    Ok(())
}

// RFC 2202 test case 2, HMAC-SHA1("Jefe", "what do ya want for nothing?").
const RFC2202_DATA: &[u8] = b"what do ya want for nothing?";
const RFC2202_HMAC_SHA1: &str = "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79";
// RFC 4231 test case 2: the same key and data under HMAC-SHA256.
const RFC4231_HMAC_SHA256: &str =
    "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";

#[test]
fn vercel_signatures_are_hmac_sha1_of_the_raw_body() -> TestResult {
    // VercelSignature.ts: x-vercel-signature is the HMAC-SHA1 of the raw
    // body, in hex, keyed with the integration's client secret.
    assert_eq!(
        sign_vercel_webhook_payload(RFC2202_DATA, "Jefe")?,
        RFC2202_HMAC_SHA1
    );
    assert!(verify_vercel_webhook_signature(
        RFC2202_DATA,
        RFC2202_HMAC_SHA1,
        "Jefe"
    ));
    // Node trims the header and reads its hex in either case.
    assert!(verify_vercel_webhook_signature(
        RFC2202_DATA,
        &format!(" {} ", RFC2202_HMAC_SHA1.to_uppercase()),
        "Jefe"
    ));
    // A SHA-256 digest is not Vercel's signature.
    assert!(!verify_vercel_webhook_signature(
        RFC2202_DATA,
        RFC4231_HMAC_SHA256,
        "Jefe"
    ));
    Ok(())
}

#[tokio::test]
async fn a_webhook_vercel_signed_is_received() -> TestResult {
    let app = build_cloud_marketplace_api_router(marketplace_state(true, true));
    let body = r#"{"id":"evt_1","type":"marketplace.invoice.paid","payload":{}}"#;
    let signature = sign_vercel_webhook_payload(body.as_bytes(), "vercel-client-secret")?;
    assert_eq!(signature.len(), 40);
    let (status, reply) = send(
        &app,
        request(
            Method::POST,
            "/marketplace/vercel/webhook",
            &[("x-vercel-signature", &signature)],
            body,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply, json!({"received": true}));
    Ok(())
}
