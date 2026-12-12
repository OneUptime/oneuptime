//! Behaviour of `ou_ee::marketplace`: cloud marketplace and Vercel routes,
//! webhook signatures, the self-hosted configuration, usage job and license.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_ee::marketplace::{build_cloud_marketplace_api_router, CloudMarketplaceState};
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
