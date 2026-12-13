//! The Enterprise server module's assembly (`ee/Server/Index.ts`): an area
//! that overrides nothing starts cleanly with no jobs, and the routers mount
//! every area the installation has.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_ee::billing::{BillingApiState, StripeBillingProvider};
use ou_ee::governance::{
    AuditLogRecorder, BrandingSettings, GovernanceApiState, HelpAndSupportSettings,
};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs, LicenseProvider,
    LicenseServerRateLimiter, TrustedLicenseKeyRing,
};
use ou_ee::marketplace::CloudMarketplaceState;
use ou_ee::scim::ScimApiState;
use ou_ee::{DefaultEnterpriseServerModule, EeAuth, EnterpriseAreaHook, EnterpriseServerModule};
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct Bare;

#[async_trait]
impl EnterpriseAreaHook for Bare {
    fn name(&self) -> &'static str {
        "Bare"
    }
}

#[tokio::test]
async fn an_area_that_overrides_nothing_starts_cleanly_with_no_jobs() {
    assert_eq!(Bare.name(), "Bare");
    assert_eq!(Bare.init().await, Ok(()));
    assert_eq!(Bare.register_worker_jobs().await, Ok(Vec::new()));
}

fn cloud_module() -> Result<DefaultEnterpriseServerModule, Box<dyn std::error::Error>> {
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
        TrustedLicenseKeyRing::empty(),
    ));
    let license_api = Arc::new(LicenseApiState {
        is_billing_enabled: true,
        provider: Arc::clone(&license),
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(64)),
            900,
        )),
        licenses: RwLock::new(HashMap::new()),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    let billing_api = Arc::new(BillingApiState {
        is_billing_enabled: true,
        webhook_secret: "whsec".to_string(),
        provider: Arc::new(
            StripeBillingProvider::new("sk_test", Some("http://127.0.0.1:9".to_string()))
                .map_err(|e| e.to_string())?,
        ),
        payg_allowed: RwLock::new(HashMap::new()),
        project_customers: RwLock::new(HashMap::new()),
        handled_events: RwLock::new(Vec::new()),
    });
    let cloud_marketplace = Arc::new(CloudMarketplaceState {
        is_billing_enabled: true,
        public_origin: "https://oneuptime.example".to_string(),
        microsoft_sign_in_configured: false,
        aws_events_secret: "aws".to_string(),
        azure_webhook_bearer: "azure".to_string(),
        gcp_events_bearer: "gcp".to_string(),
        vercel_configured: true,
        vercel_oidc_token: "vercel".to_string(),
        vercel_webhook_secret: "vercel-hook".to_string(),
        require_two_factor_for_master_admins: false,
        purchase_resolver: Arc::new(ou_ee::marketplace::UnportedMarketplaceResolver),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    });
    let scim_api = Arc::new(ScimApiState {
        license: Arc::clone(&license),
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-key")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::new()),
        status_page_connections: RwLock::new(HashMap::new()),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let governance_api = Arc::new(GovernanceApiState {
        is_billing_enabled: true,
        license,
        internal_service_secret: "internal".to_string(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: Arc::new(AuditLogRecorder::default()),
        teams: RwLock::new(HashMap::new()),
        active_sessions: RwLock::new(BTreeMap::new()),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    });
    Ok(DefaultEnterpriseServerModule::new(
        true,
        license_api,
        Some(billing_api),
        Some(cloud_marketplace),
        scim_api,
        governance_api,
        EeAuth::new(Arc::new(InMemoryAuthResolver::default())),
    ))
}

async fn status(
    router: &Router,
    method: Method,
    path: &str,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())?;
    Ok(router.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn a_cloud_module_mounts_billing_and_the_cloud_marketplaces() -> TestResult {
    let module = cloud_module()?;
    assert_eq!(
        format!("{module:?}"),
        "DefaultEnterpriseServerModule { is_billing_enabled: true, areas: 16 }"
    );

    // Each answers for itself rather than falling through to "no such route".
    let api = module.api_router();
    assert_eq!(
        status(&api, Method::POST, "/billing/webhook").await?,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(&api, Method::POST, "/marketplace/aws/events").await?,
        StatusCode::UNAUTHORIZED
    );
    let identity = module.identity_router();
    assert_eq!(
        status(&identity, Method::GET, "/vercel/sso").await?,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(&identity, Method::GET, "/no-such-route").await?,
        StatusCode::NOT_FOUND
    );
    Ok(())
}
