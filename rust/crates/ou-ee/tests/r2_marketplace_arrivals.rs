//! A buyer's arrival from a cloud marketplace (AWS register, Azure landing, Google
//! Cloud sign-up), held to Node's `MarketplaceAPI`: the token is resolved with the
//! marketplace before anything is stored, a purchase keeps one claim, and a claim
//! lapses a day after it is issued (`MarketplacePurchases.issueClaimToken`).

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::digest;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, marketplace_claim_key, CloudMarketplaceKind,
    CloudMarketplaceState, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    PendingMarketplaceClaim, ResolvedMarketplacePurchase, UnportedMarketplaceResolver,
    MARKETPLACE_CLAIM_COOKIE, MARKETPLACE_PURCHASE_TTL_HOURS,
};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MARKETPLACES: [CloudMarketplaceKind; 3] = [
    CloudMarketplaceKind::Aws,
    CloudMarketplaceKind::Azure,
    CloudMarketplaceKind::GoogleCloud,
];

/// A marketplace that knows the purchases of buyers `buyer-0`, `buyer-1`, ...: buyer
/// `n` bought purchase `n % 3`. `expired` and `other-product` are AWS's refusals;
/// it cannot read any other token.
#[derive(Debug)]
struct ThreePurchases;

#[async_trait::async_trait]
impl MarketplacePurchaseResolver for ThreePurchases {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        match token {
            "expired" => Err(MarketplaceTokenRefusal::NotLive),
            "other-product" => Err(MarketplaceTokenRefusal::Refused(
                "This AWS Marketplace link is for a different product.",
            )),
            _ => token
                .strip_prefix("buyer-")
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| ResolvedMarketplacePurchase {
                    external_subscription_id: format!("purchase-{}", n % 3),
                })
                .ok_or(MarketplaceTokenRefusal::Failed),
        }
    }
}

fn marketplace(resolver: Arc<dyn MarketplacePurchaseResolver>) -> Arc<CloudMarketplaceState> {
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
        purchase_resolver: resolver,
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    })
}

/// The buyer's browser arriving from `marketplace` with `token`, as each sends it:
/// AWS and Google post a form, Azure puts it in the landing URL.
async fn arrive(
    app: &Router,
    marketplace: CloudMarketplaceKind,
    token: &str,
) -> Result<Response, Box<dyn std::error::Error>> {
    let request = match marketplace {
        CloudMarketplaceKind::Azure => Request::builder()
            .uri(format!("/marketplace/azure/landing?token={token}"))
            .body(Body::empty())?,
        _ => {
            let (uri, field) = if marketplace == CloudMarketplaceKind::Aws {
                ("/marketplace/aws/register", "x-amzn-marketplace-token")
            } else {
                (
                    "/marketplace/google-cloud/signup",
                    "x-gcp-marketplace-token",
                )
            };
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("{field}={token}")))?
        }
    };
    Ok(app.clone().oneshot(request).await?)
}

/// The claim token the arrival's cookie holds.
fn claim_token(response: &Response) -> Result<String, Box<dyn std::error::Error>> {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .ok_or("set-cookie")?;
    let (pair, _) = cookie.split_once(';').ok_or("cookie attributes")?;
    let token = pair
        .strip_prefix(&format!("{MARKETPLACE_CLAIM_COOKIE}="))
        .ok_or("claim cookie")?;
    Ok(token.to_string())
}

/// What `/marketplace/purchase/{action}` answers a signed-in buyer holding `token`.
async fn purchase(
    app: &Router,
    action: &str,
    token: &str,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let buyer = Identities::new().user()?;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/marketplace/purchase/{action}"))
                .header(buyer.0, buyer.1)
                .header(
                    header::COOKIE,
                    format!("{MARKETPLACE_CLAIM_COOKIE}={token}"),
                )
                .body(Body::empty())?,
        )
        .await?;
    Ok(response.status())
}

/// Anyone can reach the arrival routes. A token the marketplace does not resolve
/// leaves nothing behind (Node records a purchase, and issues its claim, only for
/// a token AWS, Microsoft or Google resolved), so a flood of junk stores nothing.
#[tokio::test]
async fn a_flood_of_junk_tokens_stores_nothing() -> TestResult {
    for resolver in [
        Arc::new(UnportedMarketplaceResolver) as Arc<dyn MarketplacePurchaseResolver>,
        Arc::new(ThreePurchases),
    ] {
        let state = marketplace(resolver);
        let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
        for n in 0..300 {
            let marketplace = MARKETPLACES[n % 3];
            let response = arrive(&app, marketplace, &format!("junk-{n}")).await?;
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{marketplace:?}"
            );
            assert!(response.headers().get(header::SET_COOKIE).is_none());
        }
        assert!(state.claims.read().is_empty());
    }
    Ok(())
}

/// Node's page for each refusal (`MarketplaceAPI.handleAwsRegistration`,
/// `handleAzureLanding`, `handleGoogleCloudSignup`), 400 with a way back.
#[tokio::test]
async fn a_token_the_marketplace_refuses_gets_nodes_page() -> TestResult {
    let state = marketplace(Arc::new(ThreePurchases));
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let aws = "We could not set up your AWS Marketplace subscription";
    let azure = "We couldn't identify this purchase";
    let azure_words = "Reopen this SaaS subscription in the Azure portal or in Microsoft 365 Admin Center and select Configure Account or Manage Account again.";
    let google = "We could not set up your Google Cloud Marketplace purchase";
    let google_failed = "Something went wrong while we were reading your purchase from Google Cloud. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again.";
    for (marketplace, token, title, words) in [
        (CloudMarketplaceKind::Aws, "expired", aws, "This link from AWS Marketplace has expired. Open the subscription in AWS Marketplace and choose Set up your account again."),
        (CloudMarketplaceKind::Aws, "other-product", aws, "This AWS Marketplace link is for a different product."),
        (CloudMarketplaceKind::Aws, "unreadable", aws, "Something went wrong while we were reading your subscription from AWS. Please open the subscription in AWS Marketplace and choose Set up your account again."),
        (CloudMarketplaceKind::Azure, "expired", azure, azure_words),
        (CloudMarketplaceKind::Azure, "unreadable", azure, azure_words),
        (CloudMarketplaceKind::GoogleCloud, "expired", google, "This link from Google Cloud Marketplace has expired. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again."),
        (CloudMarketplaceKind::GoogleCloud, "other-product", google, google_failed),
        (CloudMarketplaceKind::GoogleCloud, "unreadable", google, google_failed),
    ] {
        let response = arrive(&app, marketplace, token).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        let page = String::from_utf8(response.into_body().collect().await?.to_bytes().to_vec())?;
        for text in [title, words, "Go to OneUptime"] {
            assert!(page.contains(text), "{marketplace:?} {token}: {page}");
        }
    }
    assert!(state.claims.read().is_empty());
    Ok(())
}

/// Node keeps a claim as its purchase's `claimTokenHash`: a new arrival for the same
/// purchase replaces the claim, so the store holds one per purchase, however often
/// its buyers arrive, and only the latest token answers.
#[tokio::test]
async fn the_store_holds_one_claim_per_purchase() -> TestResult {
    let state = marketplace(Arc::new(ThreePurchases));
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let mut latest = HashMap::new();
    for n in 0..90 {
        // Buyer n bought purchase n % 3; each purchase is bought on each marketplace.
        let marketplace = MARKETPLACES[(n / 3) % 3];
        let response = arrive(&app, marketplace, &format!("buyer-{n}")).await?;
        let token = claim_token(&response)?;
        if let Some(earlier) = latest.insert((marketplace, n % 3), token) {
            assert_eq!(
                purchase(&app, "details", &earlier).await?,
                StatusCode::FORBIDDEN
            );
        }
    }
    // Three purchases on each of three marketplaces.
    assert_eq!(state.claims.read().len(), 9);
    for token in latest.values() {
        assert_eq!(purchase(&app, "details", token).await?, StatusCode::OK);
    }
    Ok(())
}

/// A claim answers for `MARKETPLACE_PURCHASE_TTL_IN_HOURS` (24) after it is issued,
/// then neither shows nor completes, and the next claim written drops it.
#[tokio::test]
async fn a_claim_lapses_a_day_after_it_is_issued() -> TestResult {
    assert_eq!(MARKETPLACE_PURCHASE_TTL_HOURS, 24);
    let state = marketplace(Arc::new(ThreePurchases));
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let issued = Utc::now();
    let token = claim_token(&arrive(&app, CloudMarketplaceKind::Aws, "buyer-0").await?)?;
    let key = marketplace_claim_key(&token).ok_or("a claim token")?;
    let expires_at = state.claims.read().get(&key).ok_or("claim")?.expires_at;
    assert!(expires_at >= issued + ChronoDuration::hours(24));
    assert!(expires_at <= Utc::now() + ChronoDuration::hours(24));

    if let Some(claim) = state.claims.write().get_mut(&key) {
        claim.expires_at = Utc::now() - ChronoDuration::seconds(1);
    }
    for action in ["details", "complete"] {
        assert_eq!(
            purchase(&app, action, &token).await?,
            StatusCode::FORBIDDEN,
            "{action}"
        );
    }
    assert!(!state.claims.read().get(&key).ok_or("claim")?.completed);
    let other = claim_token(&arrive(&app, CloudMarketplaceKind::GoogleCloud, "buyer-1").await?)?;
    let claims = state.claims.read();
    assert!(!claims.contains_key(&key));
    assert_eq!(claims.len(), 1);
    assert!(claims.contains_key(&marketplace_claim_key(&other).ok_or("a claim token")?));
    Ok(())
}

/// The cookie holds a claim token in Node's form, 64 lowercase hex digits
/// (`MarketplaceClaimToken.generate`), and the store holds only its SHA-256
/// (`claimTokenHash`): what the store holds is no token, and a cookie that is no
/// token is not looked up.
#[tokio::test]
async fn a_claim_is_stored_under_its_tokens_hash() -> TestResult {
    let state = marketplace(Arc::new(ThreePurchases));
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let token = claim_token(&arrive(&app, CloudMarketplaceKind::Azure, "buyer-2").await?)?;
    assert_eq!(token.len(), 64);
    assert!(token
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let key = hex::encode(digest::digest(&digest::SHA256, token.as_bytes()));
    assert_eq!(marketplace_claim_key(&token).as_deref(), Some(key.as_str()));
    {
        let claims = state.claims.read();
        assert_eq!(claims.keys().collect::<Vec<_>>(), [&key]);
        let claim: &PendingMarketplaceClaim = claims.get(&key).ok_or("claim")?;
        assert_eq!(claim.marketplace, CloudMarketplaceKind::Azure);
        assert_eq!(claim.external_id, "purchase-2");
    }
    assert_eq!(purchase(&app, "details", &token).await?, StatusCode::OK);
    for not_the_token in [
        key.clone(),
        token.to_uppercase(),
        format!("{token}0"),
        token[1..].to_string(),
    ] {
        assert_eq!(
            marketplace_claim_key(&not_the_token).is_some(),
            not_the_token == key
        );
        assert_eq!(
            purchase(&app, "details", &not_the_token).await?,
            StatusCode::FORBIDDEN
        );
    }
    Ok(())
}
