//! PostgreSQL-backed Cloud Marketplace & Vercel HTTP routers.

use super::*;
use crate::billing::StripeBillingProvider;
use crate::caller::{sent, thrown, with_callers, Caller, EeAuth};
use crate::cloud_marketplace_adapters::{
    ActivationRefusal, CloudMarketplaceAdapters, CloudMarketplaceSettings, MarketplacePurchase,
    PurchaseStatus,
};
use crate::cloud_marketplace_inbound::{
    answer_notification, not_a_notification, not_authorized, parse_aws_marketplace_event,
    parse_azure_webhook_call, parse_google_cloud_push, MarketplaceInbound,
};
use crate::cloud_marketplace_usage::{report_unreleased, CloudMarketplaceBilling};
use crate::marketplace::{
    claim_key, constant_time_secret_eq, is_foreign_page_request, posted_token, refused_arrival,
    removed_purchase_cookies, CloudMarketplaceKind, MarketplacePurchaseResolver,
    MarketplaceTokenRefusal, PendingMarketplaceClaim, AWS_EVENTS_SECRET_HEADER, CHOOSE_A_PROJECT,
    NOT_FROM_ONEUPTIME, NO_PURCHASE_WAITING, PLEASE_SIGN_IN, PROJECT_USAGE_READ_PERMISSIONS,
    USAGE_NOT_YOURS,
};
use crate::marketplace_clients::{
    HttpMarketplacePurchaseResolver, OidcJwtVerifier, AZURE_MARKETPLACE_API_RESOURCE_ID,
    GOOGLE_OIDC_ISSUERS, GOOGLE_OIDC_JWKS_URL,
};
use crate::pg_billing::{subscription_plans_from_env, PgBillingStore, PgPayAsYouGoService};
use crate::server::{is_billing_enabled, stripe_client};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_auth::request_transport::{is_forwarded_https, is_installation_address};
use ou_auth::HttpProtocol;
use ou_billing::{SubscriptionPlan, SubscriptionPlans};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_security::ClientIpResolver;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// PG-Backed Cloud Marketplace & Vercel HTTP Routers
// ============================================================================

/// Shared state for PostgreSQL-backed Cloud Marketplace & Vercel routes.
pub struct PgCloudMarketplaceState {
    /// PostgreSQL marketplace store.
    pub store: PgMarketplaceStore,
    /// Cloud billing mode toggle (`BILLING_ENABLED=true`).
    pub is_billing_enabled: bool,
    /// The address people reach OneUptime at (`HTTP_PROTOCOL` and `HOST`): the origin its own
    /// pages post from.
    pub public_origin: String,
    /// How many proxies in front of the server are its operator's (`TRUSTED_PROXY_HOPS`), whose
    /// word on how a browser reached them is taken.
    pub trusted_proxy_hops: usize,
    /// Whether Microsoft Sign-In is configured (for Azure landing redirect).
    pub microsoft_sign_in_configured: bool,
    /// Shared secret for `POST /marketplace/aws/events`.
    pub aws_events_secret: String,
    /// Optional static bearer fallback when Azure AD OIDC env vars are unset.
    pub azure_webhook_bearer: String,
    /// Azure AD tenant ID for Entra OIDC webhook JWT verification (`AZURE_MARKETPLACE_TENANT_ID`).
    pub azure_tenant_id: Option<String>,
    /// Azure AD client ID for Entra OIDC webhook JWT verification (`AZURE_MARKETPLACE_CLIENT_ID`).
    pub azure_client_id: Option<String>,
    /// Optional override for Azure AD JWKS URL (`AZURE_MARKETPLACE_JWKS_URL`).
    pub azure_jwks_url: Option<String>,
    /// Optional static bearer fallback when GCP Pub/Sub OIDC env vars are unset.
    pub gcp_events_bearer: String,
    /// Expected OIDC audience for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE`,
    /// or Node's `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE`; with a service account and
    /// neither, the push endpoint's own URL).
    pub gcp_push_audience: Option<String>,
    /// Expected service-account email for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT`,
    /// or Node's `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL`).
    pub gcp_push_service_account: Option<String>,
    /// JWKS URL for GCP OIDC verification (`GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL`).
    pub gcp_oidc_jwks_url: String,
    /// Optional Google Cloud Marketplace provider ID (`GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID`).
    pub gcp_provider_id: Option<String>,
    /// Shared RS256 OIDC JWKS verifier.
    pub oidc_verifier: Arc<OidcJwtVerifier>,
    /// Buyer marketplace token resolver (production HTTP clients by default).
    pub purchase_resolver: Arc<dyn MarketplacePurchaseResolver>,
    /// The marketplaces this server sells through (`MarketplaceAdapters`), which activate a
    /// purchase as its buyer sets it up, and read it back when a notification comes about it.
    pub adapters: Arc<CloudMarketplaceAdapters>,
    /// The plans a new project can be created on (`SUBSCRIPTION_PLAN_*`).
    pub plans: SubscriptionPlans,
    /// Stripe, which ends a project's card subscriptions when a marketplace takes over its
    /// billing.
    pub stripe: Option<Arc<StripeBillingProvider>>,
    /// Where a purchase is completed one at a time (Valkey's locks on a server that has it).
    pub semaphore: Arc<Semaphore>,
    /// The cache a project's pay-as-you-go answers are kept in.
    pub cache: Option<Arc<dyn CacheBackend>>,
}

/// Never prints webhook secrets, bearer tokens, or OIDC tokens.
impl fmt::Debug for PgCloudMarketplaceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgCloudMarketplaceState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

impl PgCloudMarketplaceState {
    /// Builds state from `store` and environment variables (`env`), wiring production
    /// AWS/Azure/GCP purchase resolvers and RS256 OIDC JWT verifiers.
    pub fn from_env(store: PgMarketplaceStore, env: &EnvSource) -> Self {
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        // The server warns of any other spelling as it starts, and takes it for http.
        let protocol = env.parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut Vec::new());
        let public_origin = format!("{protocol}://{host}");
        // Read under the Node.js server's names too, which installs set
        // (#14400): GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL and
        // GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE.
        let gcp_push_service_account = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT")
            .or_else(|| env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL"));
        // Pub/Sub signs each push for the push endpoint's own URL unless its
        // subscription names another audience: Node's default.
        let gcp_push_audience = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE")
            .or_else(|| env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE"))
            .or_else(|| {
                gcp_push_service_account
                    .as_ref()
                    .map(|_| format!("{public_origin}/api/marketplace/google-cloud/events"))
            });
        let oidc_verifier = Arc::new(OidcJwtVerifier::new());
        let purchase_resolver = Arc::new(HttpMarketplacePurchaseResolver::from_env(
            env,
            Arc::clone(&oidc_verifier),
        ));
        Self {
            store,
            is_billing_enabled: is_billing_enabled(env),
            public_origin,
            trusted_proxy_hops: ClientIpResolver::from_env(env).trusted_proxy_hops,
            microsoft_sign_in_configured: env
                .get_non_empty("MICROSOFT_SIGN_IN_CLIENT_ID")
                .is_some(),
            aws_events_secret: env
                .get_non_empty("AWS_MARKETPLACE_EVENTS_SECRET")
                .unwrap_or_default(),
            azure_webhook_bearer: env
                .get_non_empty("AZURE_MARKETPLACE_WEBHOOK_BEARER")
                .unwrap_or_default(),
            azure_tenant_id: env.get_non_empty("AZURE_MARKETPLACE_TENANT_ID"),
            azure_client_id: env.get_non_empty("AZURE_MARKETPLACE_CLIENT_ID"),
            azure_jwks_url: env.get_non_empty("AZURE_MARKETPLACE_JWKS_URL"),
            gcp_events_bearer: env
                .get_non_empty("GCP_MARKETPLACE_EVENTS_BEARER")
                .unwrap_or_default(),
            gcp_push_audience,
            gcp_push_service_account,
            gcp_oidc_jwks_url: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL")
                .unwrap_or_else(|| GOOGLE_OIDC_JWKS_URL.to_string()),
            gcp_provider_id: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
            oidc_verifier,
            purchase_resolver,
            adapters: Arc::new(CloudMarketplaceAdapters::from_settings(
                &CloudMarketplaceSettings::from_env(env),
            )),
            plans: subscription_plans_from_env(env),
            stripe: stripe_client(env),
            semaphore: Arc::new(Semaphore::in_process()),
            cache: None,
        }
    }

    /// How the buyer's browser reached OneUptime, which decides whether its cookies are kept to
    /// HTTPS (`RequestTransport.isHttps`): over HTTPS when a proxy of the operator's says so, or
    /// at an address OneUptime is served at over HTTPS.
    fn protocol_of(&self, headers: &HeaderMap) -> HttpProtocol {
        let is_https_address = self
            .public_origin
            .strip_prefix("https://")
            .is_some_and(|host| is_installation_address(headers, None, host));
        if is_https_address || is_forwarded_https(headers, None, self.trusted_proxy_hops) {
            HttpProtocol::Https
        } else {
            HttpProtocol::Http
        }
    }

    /// What a marketplace's notification is acted on with: the purchases, and the hourly
    /// report's billing, which bills an ending purchase's last usage under the purchase's
    /// report lock. `cache` is the server's, or `local` when it has none.
    fn inbound<'a>(&'a self, local: &'a LocalCacheBackend) -> MarketplaceInbound<'a> {
        MarketplaceInbound {
            store: &self.store,
            billing: CloudMarketplaceBilling {
                pool: self.store.pool(),
                adapters: &self.adapters,
                plans: &self.plans,
                semaphore: &self.semaphore,
                cache: self.cache.as_deref().unwrap_or(local),
            },
        }
    }
}

/// Builds the PostgreSQL-backed Cloud Marketplace `/api` router.
pub fn build_pg_cloud_marketplace_api_router(
    state: Arc<PgCloudMarketplaceState>,
    auth: EeAuth,
) -> Router {
    let router = Router::new()
        .route(
            "/marketplace/aws/register",
            post(pg_aws_register_post).get(pg_aws_register_get),
        )
        .route("/marketplace/aws/events", post(pg_aws_events_handler))
        .route("/marketplace/azure/landing", get(pg_azure_landing_handler))
        .route("/marketplace/azure/webhook", post(pg_azure_webhook_handler))
        .route(
            "/marketplace/google-cloud/signup",
            post(pg_gcp_signup_post).get(pg_gcp_signup_get),
        )
        .route(
            "/marketplace/google-cloud/events",
            post(pg_gcp_events_handler),
        )
        .route(
            "/marketplace/purchase/details",
            post(pg_purchase_details_handler),
        )
        .route(
            "/marketplace/purchase/complete",
            post(pg_purchase_complete_handler),
        )
        .route(
            "/marketplace/purchase/dismiss",
            post(pg_purchase_dismiss_handler),
        )
        .route("/marketplace/usage", get(pg_project_usage_handler))
        .with_state(state);
    with_callers(router, auth)
}

/// Where a buyer sets a purchase up: the project it pays for.
const PURCHASE_PAGE: &str = "/accounts/marketplace";

/// What a buyer reads whose purchase could not be set up on arrival: the page's title, and what to
/// do next.
type NotSetUp = (&'static str, &'static str);

const AWS_NOT_SET_UP: NotSetUp = (
    "We could not set up your AWS Marketplace subscription",
    "Something went wrong while we were reading your subscription from AWS. Please open the subscription in AWS Marketplace and choose Set up your account again.",
);

/// In the words Microsoft asks publishers to use for a link that does not resolve.
const AZURE_NOT_SET_UP: NotSetUp = (
    "We couldn't identify this purchase",
    "Reopen this SaaS subscription in the Azure portal or in Microsoft 365 Admin Center and select Configure Account or Manage Account again.",
);

const GOOGLE_CLOUD_NOT_SET_UP: NotSetUp = (
    "We could not set up your Google Cloud Marketplace purchase",
    "Something went wrong while we were reading your purchase from Google Cloud. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again.",
);

/// Keeps the purchase a buyer arrives with from `marketplace`, and sends them on to `page`. When it
/// cannot be kept, the log has the reason, and the buyer reads what to do next.
async fn arrive(
    state: &PgCloudMarketplaceState,
    headers: &HeaderMap,
    (marketplace, purchase): (CloudMarketplaceKind, &ResolvedMarketplacePurchase),
    page: &str,
    (title, words): NotSetUp,
) -> Response {
    match state.store.record_arrival(marketplace, purchase).await {
        Ok(arrival) => arrival.into_redirect(page, state.protocol_of(headers)),
        Err(failure) => {
            let marketplace = marketplace.display_name();
            tracing::error!("Could not keep a purchase from {marketplace}: {failure}");
            refused_arrival(title, words)
        }
    }
}

fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
}

async fn pg_aws_register_get(State(state): State<Arc<PgCloudMarketplaceState>>) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>AWS Marketplace Registration</h1><p>Please open this page from AWS Marketplace.</p></body></html>",
    )
        .into_response()
}

async fn pg_aws_register_post(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(token) = posted_token(&headers, &body, "x-amzn-marketplace-token") else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let purchase = match state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::Aws, &token)
        .await
    {
        Ok(purchase) => purchase,
        Err(refusal) => {
            let (title, try_again) = AWS_NOT_SET_UP;
            let words = match refusal {
                MarketplaceTokenRefusal::Refused(words) => words,
                MarketplaceTokenRefusal::NotLive => "This link from AWS Marketplace has expired. Open the subscription in AWS Marketplace and choose Set up your account again.",
                MarketplaceTokenRefusal::Failed => try_again,
            };
            return Ok(refused_arrival(title, words));
        }
    };
    let purchase = (CloudMarketplaceKind::Aws, &purchase);
    Ok(arrive(&state, &headers, purchase, PURCHASE_PAGE, AWS_NOT_SET_UP).await)
}

/// An EventBridge event from the seller account, forwarded by its API destination with the
/// shared secret (`MarketplaceAPI.handleAwsEvent`): acted on as AWS has the agreement
/// ([`MarketplaceInbound::handle_aws_event`]). 404 where this server does not sell through
/// AWS Marketplace.
async fn pg_aws_events_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(aws) = state.adapters.aws.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let presented = headers
        .get(AWS_EVENTS_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_secret_eq(presented, &state.aws_events_secret) {
        return not_authorized();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(event) = parse_aws_marketplace_event(&body) else {
        return not_a_notification("Not an EventBridge event.");
    };
    let local = LocalCacheBackend::new(1);
    let outcome = state.inbound(&local).handle_aws_event(aws, &event).await;
    answer_notification(&format!("AWS {}", event.detail_type), outcome)
}

#[derive(Deserialize)]
struct PgAzureLandingQuery {
    token: Option<String>,
}

async fn pg_azure_landing_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Query(q): Query<PgAzureLandingQuery>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let is_signed_in = caller.public_route_user_id().await?.is_some();
    let Some(token) = q.token.filter(|t| !t.trim().is_empty()) else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let Ok(purchase) = state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::Azure, &token)
        .await
    else {
        let (title, words) = AZURE_NOT_SET_UP;
        return Ok(refused_arrival(title, words));
    };
    let page = if !is_signed_in && state.microsoft_sign_in_configured {
        "/identity/microsoft/sign-in"
    } else {
        PURCHASE_PAGE
    };
    let purchase = (CloudMarketplaceKind::Azure, &purchase);
    Ok(arrive(&state, &headers, purchase, page, AZURE_NOT_SET_UP).await)
}

async fn verify_azure_webhook_auth(state: &PgCloudMarketplaceState, headers: &HeaderMap) -> bool {
    let token = bearer_token(headers);
    if token.is_empty() {
        return false;
    }
    if let (Some(tenant_id), Some(client_id)) = (
        state.azure_tenant_id.as_deref(),
        state.azure_client_id.as_deref(),
    ) {
        let jwks_url = state.azure_jwks_url.clone().unwrap_or_else(|| {
            format!("https://login.microsoftonline.com/{tenant_id}/discovery/v2.0/keys")
        });
        let issuers = vec![
            format!("https://sts.windows.net/{tenant_id}/"),
            format!("https://login.microsoftonline.com/{tenant_id}/v2.0"),
        ];
        let audiences = vec![client_id.to_string(), format!("api://{client_id}")];
        let Ok(claims) = state
            .oidc_verifier
            .verify_rs256(token, &jwks_url, &issuers, &audiences, Utc::now())
            .await
        else {
            return false;
        };
        if claims.get("tid").and_then(Value::as_str) != Some(tenant_id) {
            return false;
        }
        let caller = claims
            .get("appid")
            .or_else(|| claims.get("azp"))
            .and_then(Value::as_str);
        return caller == Some(AZURE_MARKETPLACE_API_RESOURCE_ID);
    }
    constant_time_secret_eq(token, &state.azure_webhook_bearer)
}

/// A Microsoft connection webhook call (`MarketplaceAPI.handleAzureWebhook`): acted on once
/// its bearer token checks out, as Microsoft has the operation and the subscription
/// ([`MarketplaceInbound::handle_azure_webhook`]). 404 where this server does not sell
/// through Microsoft Marketplace.
async fn pg_azure_webhook_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(azure) = state.adapters.azure.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !verify_azure_webhook_auth(&state, &headers).await {
        tracing::warn!(
            "Refused a Microsoft Marketplace webhook call: its bearer token does not check out."
        );
        return not_authorized();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(call) = parse_azure_webhook_call(&body) else {
        return not_a_notification("Not a Microsoft Marketplace webhook.");
    };
    let local = LocalCacheBackend::new(1);
    let outcome = state
        .inbound(&local)
        .handle_azure_webhook(azure, &call)
        .await;
    answer_notification(&format!("Azure {}", call.action), outcome)
}

async fn pg_gcp_signup_get(State(state): State<Arc<PgCloudMarketplaceState>>) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>Google Cloud Marketplace</h1><p>Please open this page from Google Cloud Marketplace.</p></body></html>",
    )
        .into_response()
}

async fn pg_gcp_signup_post(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(token) = posted_token(&headers, &body, "x-gcp-marketplace-token") else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let purchase = match state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::GoogleCloud, &token)
        .await
    {
        Ok(purchase) => purchase,
        Err(refusal) => {
            let (title, try_again) = GOOGLE_CLOUD_NOT_SET_UP;
            let words = match refusal {
                MarketplaceTokenRefusal::NotLive => "This link from Google Cloud Marketplace has expired. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again.",
                MarketplaceTokenRefusal::Refused(_) | MarketplaceTokenRefusal::Failed => try_again,
            };
            return Ok(refused_arrival(title, words));
        }
    };
    let purchase = (CloudMarketplaceKind::GoogleCloud, &purchase);
    Ok(arrive(
        &state,
        &headers,
        purchase,
        PURCHASE_PAGE,
        GOOGLE_CLOUD_NOT_SET_UP,
    )
    .await)
}

async fn verify_gcp_events_auth(state: &PgCloudMarketplaceState, headers: &HeaderMap) -> bool {
    let token = bearer_token(headers);
    if token.is_empty() {
        return false;
    }
    if let (Some(audience), Some(service_account)) = (
        state.gcp_push_audience.as_deref(),
        state.gcp_push_service_account.as_deref(),
    ) {
        let issuers: Vec<String> = GOOGLE_OIDC_ISSUERS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let audiences = vec![audience.to_string()];
        let Ok(claims) = state
            .oidc_verifier
            .verify_rs256(
                token,
                &state.gcp_oidc_jwks_url,
                &issuers,
                &audiences,
                Utc::now(),
            )
            .await
        else {
            return false;
        };
        return claims.get("email").and_then(Value::as_str) == Some(service_account)
            && claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    }
    constant_time_secret_eq(token, &state.gcp_events_bearer)
}

/// A Pub/Sub push from the listing's subscription (`MarketplaceAPI.handleGoogleCloudEvent`):
/// acted on once its token checks out, as the Procurement API has the entitlement
/// ([`MarketplaceInbound::handle_google_cloud_event`]). A message that is not a marketplace
/// event is acknowledged, as it never becomes one. 404 where this server does not sell
/// through Google Cloud Marketplace.
async fn pg_gcp_events_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(google) = state.adapters.google_cloud.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !verify_gcp_events_auth(&state, &headers).await {
        tracing::warn!(
            "Refused a Google Cloud Marketplace Pub/Sub delivery: its token does not check out."
        );
        return not_authorized();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(event) = parse_google_cloud_push(&body) else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let local = LocalCacheBackend::new(1);
    let outcome = state
        .inbound(&local)
        .handle_google_cloud_event(google, state.gcp_provider_id.as_deref(), &event)
        .await;
    answer_notification(&format!("Google Cloud {}", event.event_type), outcome)
}

async fn pg_claimed_purchase(
    state: &PgCloudMarketplaceState,
    headers: &HeaderMap,
    caller: &Caller,
) -> Result<(Uuid, Uuid, PendingMarketplaceClaim), Response> {
    if is_foreign_page_request(headers, &state.public_origin) {
        return Err(sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME));
    }
    let session = caller.signed_in().await?;
    let Some(key) = claim_key(headers) else {
        return Err(thrown(StatusCode::FORBIDDEN, NO_PURCHASE_WAITING));
    };
    let found = state
        .store
        .find_claim_by_hash(&key)
        .await
        .map_err(|failure| caller.failed(failure))?;
    let Some((sub_id, claim)) = found else {
        return Err(thrown(StatusCode::FORBIDDEN, NO_PURCHASE_WAITING));
    };
    let Some(user_id) = session.user_id().and_then(|raw| Uuid::parse_str(raw).ok()) else {
        return Err(thrown(StatusCode::UNAUTHORIZED, PLEASE_SIGN_IN));
    };
    Ok((sub_id, user_id, claim))
}

/// Whether the buyer may link a purchase to `project_id`, as
/// `MarketplacePurchaseClaim.validateChoice` asked before the marketplace is asked anything:
/// it is one of the buyer's projects and not blocked, and its refusal
/// ([`ProjectRefusal::of`]) is none. Refused in Node's words.
async fn assert_may_link(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<(), Response> {
    let project: Option<(bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "billingMarketplace" IS NOT NULL, "resellerId" IS NOT NULL,
                  COALESCE("isBlocked", false)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(state.store.pool())
    .await
    .map_err(|failure| caller.failed(failure))?;
    let buyer = caller
        .user_in_project(&user_id.to_string(), &project_id.to_string())
        .await
        .map_err(|err| caller.thrown_error(&err))?;
    let (Some((is_billed_by_marketplace, is_resold, false)), Some(buyer)) = (project, buyer) else {
        return Err(thrown(StatusCode::BAD_REQUEST, NOT_A_MEMBER_OF_THE_PROJECT));
    };
    let may_link = buyer.holds_any_of(MAY_LINK_A_PURCHASE);
    match ProjectRefusal::of(is_billed_by_marketplace, is_resold, may_link) {
        Some(refusal) => Err(thrown(StatusCode::BAD_REQUEST, refusal.words())),
        None => Ok(()),
    }
}

/// One of the buyer's projects, as the purchase page lists it.
struct BuyerProject {
    id: Uuid,
    name: String,
    refusal: Option<ProjectRefusal>,
}

/// Every project the buyer belongs to and that is not blocked, by name, each with why
/// `purchase` cannot pay for it, if it cannot (`MarketplacePurchaseClaim.listProjects`):
/// listed rather than hidden, so a buyer who cannot find their project knows what to do
/// about it. The project the purchase already pays for is its own, not one billed by
/// another marketplace purchase.
async fn buyer_projects(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    user_id: Uuid,
    purchase: &MarketplacePurchase,
) -> Result<Vec<BuyerProject>, Response> {
    let rows: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT p."_id", p."name", p."billingMarketplace" IS NOT NULL,
                  p."resellerId" IS NOT NULL
           FROM "Project" p
           JOIN "TeamMember" tm ON tm."projectId" = p."_id"
           WHERE tm."userId" = $1
             AND tm."hasAcceptedInvitation" = true
             AND tm."deletedAt" IS NULL
             AND p."deletedAt" IS NULL
             AND NOT COALESCE(p."isBlocked", false)
           ORDER BY p."name" ASC"#,
    )
    .bind(user_id)
    .fetch_all(state.store.pool())
    .await
    .map_err(|failure| caller.failed(failure))?;
    let mut projects = Vec::with_capacity(rows.len());
    for (id, name, is_billed_by_marketplace, is_resold) in rows {
        let buyer = caller
            .user_in_project(&user_id.to_string(), &id.to_string())
            .await
            .map_err(|err| caller.thrown_error(&err))?;
        let may_link = buyer.is_some_and(|buyer| buyer.holds_any_of(MAY_LINK_A_PURCHASE));
        let is_billed_by_another = is_billed_by_marketplace && purchase.project_id != Some(id);
        projects.push(BuyerProject {
            id,
            name,
            refusal: ProjectRefusal::of(is_billed_by_another, is_resold, may_link),
        });
    }
    Ok(projects)
}

/// The plans a new project can be created on: every plan with a list price
/// (`MarketplacePurchaseClaim.getPlans`).
pub(super) fn purchase_plans(plans: &SubscriptionPlans) -> Vec<Value> {
    plans
        .plans()
        .iter()
        .filter(|plan| !plan.is_custom_pricing())
        .filter_map(|plan| {
            let plan_id = plan.monthly_plan_id().filter(|id| !id.is_empty())?;
            Some(serde_json::json!({
                "planId": plan_id,
                "name": plan.name(),
                "monthlyPricePerUserInUSD": plan.monthly_subscription_amount_in_usd(),
                "isCustomPricing": false,
            }))
        })
        .collect()
}

/// Whether `user_id` may create a project here: a master admin always, anybody else unless
/// a master admin restricted project creation (`DatabaseConfig.shouldDisableUserProjectCreation`).
/// Also the buyer's email.
async fn may_create_project(
    pool: &PgPool,
    caller: &Caller,
    user_id: Uuid,
) -> Result<(String, bool), Response> {
    let user: Option<(String, bool)> = sqlx::query_as(
        r#"SELECT "email", COALESCE("isMasterAdmin", false) FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|failure| caller.failed(failure))?;
    let Some((email, is_master_admin)) = user else {
        return Err(thrown(StatusCode::BAD_REQUEST, "User not found."));
    };
    let is_restricted: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableUserProjectCreation", false) FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    .map_err(|failure| caller.failed(failure))?
    .unwrap_or(false);
    Ok((email, is_master_admin || !is_restricted))
}

/// The purchase a claim was issued for, refused as gone when it no longer is.
async fn claimed_purchase_record(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    purchase_id: Uuid,
) -> Result<MarketplacePurchase, Response> {
    state
        .store
        .purchase(purchase_id)
        .await
        .map_err(|failure| caller.failed(failure))?
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, "This purchase was not found."))
}

/// What the purchase page shows of a purchase (`MarketplacePurchaseClaim.getDetails`): what
/// the marketplace said of it and its buyer, the projects it can be linked to, and the plans
/// a new project can start on.
async fn pg_purchase_details_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (purchase_id, user_id, _) = pg_claimed_purchase(&state, &headers, &caller).await?;
    let purchase = claimed_purchase_record(&state, &caller, purchase_id).await?;
    let (email, can_create_project) =
        may_create_project(state.store.pool(), &caller, user_id).await?;
    let facts: (Option<String>, bool) = sqlx::query_as(
        r#"SELECT "purchaserEmail", COALESCE("isFreeTrial", false)
           FROM "MarketplaceSubscription" WHERE "_id" = $1"#,
    )
    .bind(purchase_id)
    .fetch_one(state.store.pool())
    .await
    .map_err(|failure| caller.failed(failure))?;
    let projects = buyer_projects(&state, &caller, user_id, &purchase).await?;
    let linked_project_id = purchase
        .project_id
        .filter(|linked| projects.iter().any(|project| project.id == *linked));
    let projects: Vec<Value> = projects
        .into_iter()
        .map(|project| {
            let mut item = serde_json::json!({
                "id": project.id.to_string(),
                "name": project.name,
                "isEligible": project.refusal.is_none(),
            });
            if let Some(refusal) = project.refusal {
                item["refusal"] = serde_json::json!(refusal.as_str());
            }
            item
        })
        .collect();
    let status = purchase.status.unwrap_or(PurchaseStatus::Pending);
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "marketplace": purchase.marketplace.as_db_str(),
            "marketplaceName": purchase.marketplace.display_name(),
            "status": status.as_str(),
            "buyerId": purchase.external_customer_id,
            "buyerEmail": facts.0,
            "marketplacePlan": purchase.external_plan_id,
            "isFreeTrial": facts.1,
            "linkedProjectId": linked_project_id.map(|id| id.to_string()),
            "signedInEmail": email,
            "projects": projects,
            "plans": purchase_plans(&state.plans),
            "canCreateProject": can_create_project,
        })),
    )
        .into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewProjectChoice {
    name: String,
    plan_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgPurchaseCompleteBody {
    project_id: Option<Value>,
    project_name: Option<String>,
    plan_id: Option<String>,
    new_project: Option<NewProjectChoice>,
}

/// The project the buyer chose (`MarketplaceAPI`'s `purchase/complete`): `projectId` when it
/// is an ID, else a new one named by `projectName` (and `newProject`) on `planId`. `None`
/// when they chose neither, which is refused once the purchase is read.
pub(super) fn parse_claim_project_target(raw_body: &[u8]) -> Option<ClaimProjectTarget> {
    let body: PgPurchaseCompleteBody = serde_json::from_slice(raw_body).unwrap_or_default();
    match body.project_id {
        Some(Value::String(raw)) => Uuid::parse_str(raw.trim())
            .ok()
            .map(ClaimProjectTarget::Existing),
        Some(_) => None,
        None => body
            .project_name
            .map(|name| ClaimProjectTarget::CreateNew {
                name,
                plan_id: body.plan_id.unwrap_or_default(),
            })
            .or_else(|| {
                body.new_project.map(|np| ClaimProjectTarget::CreateNew {
                    name: np.name,
                    plan_id: np.plan_id.unwrap_or_default(),
                })
            }),
    }
}

/// A new project's name and plan, checked (`MarketplacePurchaseClaim.validateChoice`).
fn new_project_plan<'a>(
    plans: &'a SubscriptionPlans,
    name: &str,
    plan_id: &str,
) -> Result<&'a SubscriptionPlan, Response> {
    let name = name.trim();
    if name.is_empty() {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "Enter a name for the new project.",
        ));
    }
    if name.chars().count() > MAX_NEW_PROJECT_NAME_LENGTH {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("A project name can be at most {MAX_NEW_PROJECT_NAME_LENGTH} characters."),
        ));
    }
    plans
        .by_id(plan_id)
        .filter(|plan| !plan.is_custom_pricing())
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, CHOOSE_A_PLAN))
}

/// Links the purchase (`POST /marketplace/purchase/complete`,
/// `MarketplacePurchaseClaim.complete`), one completion of a purchase at a time, so two tabs,
/// or a double click, cannot activate it twice or link it to two projects. Answers the
/// project it now pays for, and where its billing page is.
async fn pg_purchase_complete_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (purchase_id, user_id, _) = pg_claimed_purchase(&state, &headers, &caller).await?;
    let target = parse_claim_project_target(&raw_body);
    let lock = LockRequest {
        lock_timeout: Some(std::time::Duration::from_secs(60)),
        acquire_timeout: Some(std::time::Duration::from_secs(30)),
        ..LockRequest::new(COMPLETE_LOCK_NAMESPACE, purchase_id.to_string())
    };
    let held = state.semaphore.lock(lock).await;
    let held = held.map_err(|failure| caller.failed(failure))?;
    let completed = complete_purchase(&state, &caller, purchase_id, user_id, target).await;
    report_unreleased(
        "marketplace purchase completion",
        state.semaphore.release(&held).await.err(),
    );
    let project_id = completed?;
    Ok((
        StatusCode::OK,
        removed_purchase_cookies(state.protocol_of(&headers)),
        Json(serde_json::json!({
            "projectId": project_id.to_string(),
            "redirectUrl": billing_page(project_id),
        })),
    )
        .into_response())
}

/// The buyer's choice, checked: one of their projects they may move over, or a new one with
/// a name and a plan.
enum Choice<'a> {
    Existing(Uuid),
    New {
        name: String,
        plan: &'a SubscriptionPlan,
    },
}

/// `MarketplacePurchaseClaim.complete`, under the purchase's lock: the buyer's choice checked
/// first, then the marketplace asked to activate the purchase - which, on Microsoft
/// Marketplace, is when billing starts - and only once it has it active is a project created
/// or moved over, linked with what the marketplace answered. A refusal from the marketplace
/// is shown to the buyer in its own words.
async fn complete_purchase(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    purchase_id: Uuid,
    user_id: Uuid,
    target: Option<ClaimProjectTarget>,
) -> Result<Uuid, Response> {
    let purchase = claimed_purchase_record(state, caller, purchase_id).await?;
    // Already set up: the same answer again, for the same buyer.
    if let Some(linked) = purchase.project_id {
        let projects = buyer_projects(state, caller, user_id, &purchase).await?;
        if projects.iter().any(|project| project.id == linked) {
            return Ok(linked);
        }
        return Err(thrown(StatusCode::BAD_REQUEST, SET_UP_FOR_ANOTHER_PROJECT));
    }
    let target =
        target.ok_or_else(|| thrown(StatusCode::BAD_REQUEST, CHOOSE_A_PROJECT_OR_NAME_ONE))?;
    let choice = match target {
        ClaimProjectTarget::Existing(project_id) => {
            assert_may_link(state, caller, user_id, project_id).await?;
            Choice::Existing(project_id)
        }
        ClaimProjectTarget::CreateNew { name, plan_id } => {
            let plan = new_project_plan(&state.plans, &name, &plan_id)?;
            // Asked before the marketplace activates anything this could not then link.
            let (_, may_create) = may_create_project(state.store.pool(), caller, user_id).await?;
            if !may_create {
                return Err(thrown(StatusCode::FORBIDDEN, PROJECT_CREATION_RESTRICTED));
            }
            Choice::New { name, plan }
        }
    };
    let marketplace = purchase.marketplace.display_name();
    let Some(adapter) = state.adapters.get(purchase.marketplace) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("{marketplace} is not available on this server."),
        ));
    };
    let activation = adapter.activate(&purchase).await.map_err(|refusal| match refusal {
        ActivationRefusal::Refused(words) => thrown(StatusCode::BAD_REQUEST, words),
        ActivationRefusal::Unreachable(err) => {
            tracing::error!(
                "Could not activate marketplace purchase {purchase_id} on {marketplace}: {}",
                err.message
            );
            thrown(
                StatusCode::BAD_REQUEST,
                &format!("We could not reach {marketplace} to set up your purchase. Please try again in a minute."),
            )
        }
    })?;
    let billing = PgBillingStore::new(state.store.pool().clone());
    let (target, served_before) = match &choice {
        Choice::Existing(project_id) => {
            let served = billing.read_served_projects(&[*project_id]).await;
            let served = served.map_err(|failure| caller.failed(failure))?;
            (LinkTarget::Existing(*project_id), served)
        }
        Choice::New { name, plan } => (
            LinkTarget::New {
                name: name.trim(),
                plan,
            },
            HashSet::new(),
        ),
    };
    let link = PurchaseLink {
        purchase_id,
        marketplace: purchase.marketplace,
        user_id,
        target,
        facts: &activation.facts,
        now: Utc::now(),
    };
    let linked = state
        .store
        .link_to_project(link)
        .await
        .map_err(|err| err.into_response(caller))?;
    let project_id = linked.project_id;
    if let Choice::New { .. } = choice {
        // As for anyone who joins a project; one who has none is told by default.
        let pool = state.store.pool();
        let _ = seed_default_notification_settings_for_user(pool, project_id, user_id).await;
    } else {
        // A project the move serves again has its probe work made due now (#12697).
        let resumed = billing
            .resume_served_projects(&[project_id], &served_before, Utc::now())
            .await;
        resumed.map_err(|failure| caller.failed(failure))?;
    }
    end_card_subscriptions(state.stripe.as_deref(), &linked.card_subscriptions).await;
    let payg =
        PgPayAsYouGoService::new(Arc::new(billing), state.cache.clone(), state.plans.clone());
    payg.invalidate(project_id).await;
    Ok(project_id)
}

/// The card subscriptions of a project a marketplace now bills, each ended now and settled on
/// one final invoice for what it already owes (`BillingService.cancelSubscriptionWithFinalInvoice`).
/// Lenient, as Node's was: the marketplace already bills the project, so a cancellation that
/// does not go through is logged for follow-up rather than undoing the move.
async fn end_card_subscriptions(stripe: Option<&StripeBillingProvider>, subscriptions: &[String]) {
    for subscription_id in subscriptions {
        let cancelled = match stripe {
            Some(stripe) => stripe
                .cancel_subscription_with_final_invoice(subscription_id)
                .await
                .map_err(|err| err.to_string()),
            None => Err("Stripe is not configured.".to_string()),
        };
        if let Err(err) = cancelled {
            tracing::error!("Could not cancel subscription {subscription_id} with a final invoice after its project moved to marketplace billing: {err}");
        }
    }
}

async fn pg_purchase_dismiss_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if is_foreign_page_request(&headers, &state.public_origin) {
        return Ok(sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME));
    }
    if let Some(key) = claim_key(&headers) {
        let dismissed = state.store.dismiss_claim(&key).await;
        dismissed.map_err(|failure| caller.failed(failure))?;
    }
    Ok((
        StatusCode::OK,
        removed_purchase_cookies(state.protocol_of(&headers)),
        Json(serde_json::json!({})),
    )
        .into_response())
}

async fn pg_project_usage_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let session = caller.signed_in().await?;
    if !session.holds_any_of(PROJECT_USAGE_READ_PERMISSIONS) && !session.is_master_admin() {
        return Ok(thrown(StatusCode::FORBIDDEN, USAGE_NOT_YOURS));
    }
    let Some(pid) = session
        .project_id()
        .and_then(|raw| Uuid::parse_str(raw).ok())
    else {
        return Ok(thrown(StatusCode::FORBIDDEN, CHOOSE_A_PROJECT));
    };
    let usage = state.store.project_usage(pid, Utc::now()).await;
    let usage = usage.map_err(|failure| caller.failed(failure))?;
    Ok((StatusCode::OK, Json(usage)).into_response())
}

/// A project billed through a marketplace, as it is made (`MarketplacePurchaseClaim.createProject`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MarketplaceProject<'a> {
    pub name: &'a str,
    pub marketplace: &'a str,
    pub plan_id: Option<&'a str>,
    pub plan_name: Option<&'a str>,
    /// When the trial of its plan ends.
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// Makes `project`, owned by `owner`, with what every new project has.
pub(crate) async fn insert_marketplace_project(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    owner: Uuid,
    project: MarketplaceProject<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "createdByUserId",
               "billingMarketplace", "paymentProviderPlanId", "planName", "trialEndsAt",
               "paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus",
               "welcomeChecklistState"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'active', 'active',
                   '{"startedWithOutcomes": true}'::jsonb)"#,
    )
    .bind(id)
    .bind(project.name)
    .bind(format!("mp-{}", id.simple()))
    .bind(owner)
    .bind(project.marketplace)
    .bind(project.plan_id)
    .bind(project.plan_name)
    .bind(project.trial_ends_at)
    .execute(&mut **tx)
    .await?;
    seed_marketplace_project_defaults(tx, id, owner).await
}
