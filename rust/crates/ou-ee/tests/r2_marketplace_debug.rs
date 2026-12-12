//! Printing marketplace configuration and state shows no secret: what a log or a
//! panic message carries is safe to read.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use ou_base_api::InMemoryAuthResolver;
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, CloudMarketplaceKind, CloudMarketplaceState,
    MarketplacePurchaseResolver, MarketplaceTokenRefusal, ResolvedMarketplacePurchase,
    SelfHostedMarketplaceConfig, MARKETPLACE_CLAIM_COOKIE,
};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A marketplace that resolves every token to purchase `purchase-1`.
#[derive(Debug)]
struct OnePurchase;

#[async_trait::async_trait]
impl MarketplacePurchaseResolver for OnePurchase {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        _token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: "purchase-1".to_string(),
        })
    }
}

#[tokio::test]
async fn printing_marketplace_settings_and_state_shows_no_secret() -> TestResult {
    let secrets = [
        "secret-aws-events",
        "secret-azure-bearer",
        "secret-gcp-bearer",
        "secret-vercel-oidc",
        "secret-vercel-webhook",
        "secret-marketplace-token",
    ];
    let state = Arc::new(CloudMarketplaceState {
        is_billing_enabled: true,
        public_origin: "https://oneuptime.example".to_string(),
        microsoft_sign_in_configured: true,
        aws_events_secret: secrets[0].to_string(),
        azure_webhook_bearer: secrets[1].to_string(),
        gcp_events_bearer: secrets[2].to_string(),
        vercel_configured: true,
        vercel_oidc_token: secrets[3].to_string(),
        vercel_webhook_secret: secrets[4].to_string(),
        require_two_factor_for_master_admins: true,
        purchase_resolver: Arc::new(OnePurchase),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    });
    // A buyer arrives, so the state holds a claim, and the claim token is a secret too.
    let arrival = build_cloud_marketplace_api_router(
        Arc::clone(&state),
        ou_ee::EeAuth::new(Arc::new(InMemoryAuthResolver::new(
            "marketplace-test-secret",
        ))),
    )
    .oneshot(
        Request::builder()
            .method(Method::POST)
            .uri("/marketplace/aws/register")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "x-amzn-marketplace-token={}",
                secrets[5]
            )))?,
    )
    .await?;
    assert_eq!(arrival.status(), StatusCode::SEE_OTHER);
    let cookie = arrival
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .ok_or("set-cookie")?;
    let claim_token = cookie
        .split(';')
        .next()
        .and_then(|pair| pair.strip_prefix(&format!("{MARKETPLACE_CLAIM_COOKIE}=")))
        .ok_or("claim cookie")?;
    assert_eq!(state.claims.read().len(), 1);

    let google = SelfHostedMarketplaceConfig::GoogleCloud {
        service_name: "oneuptime.endpoints.acme-prod.cloud.goog".to_string(),
        consumer_id: "project:acme-prod".to_string(),
        reporting_key: "secret-reporting-key".to_string(),
        entitlement_id: Some("entitlement-1".to_string()),
    };
    for printed in [
        format!("{state:?}"),
        format!("{state:#?}"),
        format!("{google:?}"),
        format!("{google:#?}"),
    ] {
        for secret in secrets
            .iter()
            .chain([&claim_token, &"secret-reporting-key"])
        {
            assert!(!printed.contains(secret), "{secret} in {printed}");
        }
    }
    Ok(())
}
