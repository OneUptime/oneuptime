//! The Cloud Marketplace webhooks, held to what Node's `MarketplaceAPI` answers
//! (`ee/Server/CloudMarketplace/API/MarketplaceAPI.ts`).

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::InMemoryAuthResolver;
use ou_ee::marketplace::{build_cloud_marketplace_api_router, CloudMarketplaceState};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn marketplace() -> Router {
    build_cloud_marketplace_api_router(
        Arc::new(CloudMarketplaceState {
            is_billing_enabled: true,
            public_origin: "https://oneuptime.example".to_string(),
            microsoft_sign_in_configured: true,
            aws_events_secret: "aws-events-secret".to_string(),
            azure_webhook_bearer: "azure-bearer".to_string(),
            gcp_events_bearer: "gcp-bearer".to_string(),
            vercel_configured: false,
            vercel_oidc_token: "vercel-oidc".to_string(),
            vercel_webhook_secret: "vercel-client-secret".to_string(),
            require_two_factor_for_master_admins: true,
            purchase_resolver: Arc::new(ou_ee::marketplace::UnportedMarketplaceResolver),
            claims: RwLock::new(HashMap::new()),
            project_usage: RwLock::new(HashMap::new()),
            vercel_installations: RwLock::new(HashMap::new()),
            vercel_idempotency: RwLock::new(HashMap::new()),
        }),
        ou_ee::EeAuth::new(Arc::new(InMemoryAuthResolver::new(
            "marketplace-test-secret",
        ))),
    )
}

async fn azure_webhook(
    app: &Router,
    body: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/azure/webhook")
                .header(header::AUTHORIZATION, "Bearer azure-bearer")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

/// `AzureMarketplaceInbound.parseWebhookBody` takes a call only when its operation
/// `id`, `subscriptionId` and `action` are non-empty strings, and nothing else in
/// the body changes the answer: what is not a call is refused with 400, never
/// asked to be retried.
#[tokio::test]
async fn an_azure_webhook_body_is_read_as_node_reads_it() -> TestResult {
    let app = marketplace();
    let refused = json!({ "message": "Not a Microsoft Marketplace webhook." });
    for body in [
        r#"{"simulateTransientError":true}"#,
        r#"{"id":"op-1","subscriptionId":"sub-1","action":"Unsubscribe","simulateTransientError":true}"#,
        r#"{"subscriptionId":"sub-1","action":"Unsubscribe"}"#,
        r#"{"id":"","subscriptionId":"sub-1","action":"Unsubscribe"}"#,
        r#"{"id":"op-1","subscriptionId":7,"action":"Unsubscribe"}"#,
        r#"{"id":"op-1","subscriptionId":"sub-1"}"#,
        r#"["op-1","sub-1","Unsubscribe"]"#,
        r#""op-1""#,
    ] {
        let expected = if body.contains(r#""id":"op-1","subscriptionId":"sub-1","action""#) {
            (StatusCode::OK, json!({ "received": true }))
        } else {
            (StatusCode::BAD_REQUEST, refused.clone())
        };
        assert_eq!(azure_webhook(&app, body).await?, expected, "{body}");
    }
    Ok(())
}
