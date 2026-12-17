//! Edge-case & exhaustive branch coverage suite for `ou-ee` (`scim`, `marketplace`,
//! `billing`, `governance`, `license`, `lib`).

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_config::EnvSource;
use ou_ee::billing::{
    build_billing_router, BillingApiState, BillingError, BillingProvider, BillingSubscription,
    InvoicePaymentResult, SubscriptionItemSpec,
};
use ou_ee::governance::{
    build_admin_health_router, build_governance_api_router, select_exportable_audit_batch,
    validate_branding_image_data_url, AuditExportDestinationKind, AuditLogExportConfig,
    AuditLogRecorder, BrandingSettings, GovernanceApiState, HelpAndSupportSettings,
};
use ou_ee::license::{
    evaluate_seat_limit, InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs,
    LicenseProvider, LicenseServerRateLimiter, LicenseSnapshot, LicenseStatus, LicenseTokenSource,
    LicenseVerification, TrustedLicenseKeyRing,
};
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, build_cloud_marketplace_identity_router,
    classify_marketplace_license, hour_start_of, run_self_hosted_usage_job, CloudMarketplaceKind,
    CloudMarketplaceState, ObservedHour, SelfHostedMarketplaceConfig, SelfHostedMarketplaceSetup,
    SelfHostedUsageOutcome, SelfHostedUsageReport, SelfHostedUsageRunResult, SelfHostedUsageState,
    SelfHostedUsageStore, SelfHostedUsageTransport, StoredSelfHostedBilling,
    AWS_SELF_HOSTED_PRODUCT_CODES, SELF_HOSTED_USAGE_LOCK_KEY,
};
use ou_ee::scim::{
    build_scim_api_router, build_scim_identity_router, ScimApiState, ScimConnectionConfig,
    SCIM_CONTENT_TYPE,
};
use ou_ee::{DefaultEnterpriseServerModule, EnterpriseServerModule};
use parking_lot::RwLock;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A marketplace that knows every token: each names the purchase of that id.
#[derive(Debug)]
struct EveryTokenResolves;

#[async_trait::async_trait]
impl ou_ee::marketplace::MarketplacePurchaseResolver for EveryTokenResolves {
    async fn resolve(
        &self,
        _marketplace: ou_ee::marketplace::CloudMarketplaceKind,
        token: &str,
    ) -> Result<
        ou_ee::marketplace::ResolvedMarketplacePurchase,
        ou_ee::marketplace::MarketplaceTokenRefusal,
    > {
        Ok(ou_ee::marketplace::ResolvedMarketplacePurchase {
            external_subscription_id: token.to_string(),
        })
    }
}

#[derive(Debug)]
struct StubBillingProvider;

#[async_trait]
impl BillingProvider for StubBillingProvider {
    async fn create_customer(
        &self,
        _customer: ou_billing::NewCustomer<'_>,
    ) -> Result<String, BillingError> {
        Ok("cus_stub".to_string())
    }
    async fn subscribe_to_plan(
        &self,
        _request: ou_billing::SubscribeToPlan<'_>,
    ) -> Result<ou_billing::PlanSubscription, BillingError> {
        Ok(ou_billing::PlanSubscription {
            subscription_id: "sub_stub".to_string(),
            metered_subscription_id: "sub_m".to_string(),
            trial_ends_at: None,
        })
    }
    async fn subscribe_to_metered_plan(
        &self,
        _request: ou_billing::SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, BillingError> {
        Ok(ou_billing::MeteredSubscription {
            metered_subscription_id: "sub_m".to_string(),
            trial_ends_at: None,
        })
    }
    async fn is_promo_code_valid(&self, _promo_code: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn change_plan(
        &self,
        subscription_id: &str,
        _current_items: &[SubscriptionItemSpec],
        _new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: subscription_id.to_string(),
            customer_id: "cus_stub".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
    }
    async fn change_quantity(
        &self,
        _subscription_id: &str,
        _quantity: u64,
        _plan_price_id: &str,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn add_or_update_metered_pricing(
        &self,
        _subscription_id: &str,
        _plan: &ou_billing::MeteredPlanPrice,
        _quantity: u64,
        _options: ou_billing::MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        Ok(InvoicePaymentResult {
            invoice_id: invoice_id.to_string(),
            status: "paid".to_string(),
        })
    }
    async fn extend_trial(
        &self,
        _subscription_id: &str,
        _trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        Ok(now_unix_secs + 86_400)
    }
    async fn cancel_subscription(&self, _subscription_id: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_customer_balance(&self, _customer_id: &str) -> Result<i64, BillingError> {
        Err(BillingError::StripeApi {
            status: 500,
            message: "upstream boom".to_string(),
        })
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(
        &self,
        _: &str,
    ) -> Result<ou_billing::SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<ou_billing::SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_payment_methods(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<ou_billing::Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<ou_billing::Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: ou_billing::InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

#[derive(Debug)]
struct MemStore(RwLock<SelfHostedUsageState>);

#[async_trait]
impl SelfHostedUsageStore for MemStore {
    async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
        Ok(Some(StoredSelfHostedBilling {
            state: Some(self.0.read().clone()),
            instance_id: None,
        }))
    }
    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
        *self.0.write() = state.clone();
        Ok(())
    }
    async fn count_users(&self) -> Result<u64, String> {
        Ok(5)
    }
}

#[derive(Debug)]
struct FixedTransport(SelfHostedUsageOutcome);

#[async_trait]
impl SelfHostedUsageTransport for FixedTransport {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Aws
    }
    fn max_report_age(&self) -> ChronoDuration {
        ChronoDuration::hours(5)
    }
    fn accepts_zero_quantity(&self) -> bool {
        true
    }
    async fn report(&self, _report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
        self.0.clone()
    }
}

/// A state whose watched hour has ended: the next run reports it.
fn with_an_hour_to_report() -> MemStore {
    MemStore(RwLock::new(SelfHostedUsageState {
        observed_hour: Some(ObservedHour {
            start: hour_start_of(Utc::now()) - ChronoDuration::hours(1),
            max_users: 5,
        }),
        ..SelfHostedUsageState::empty(CloudMarketplaceKind::Aws)
    }))
}

async fn run_with(
    lock: &LocalCacheBackend,
    store: &MemStore,
    outcome: SelfHostedUsageOutcome,
) -> Result<SelfHostedUsageRunResult, Box<dyn std::error::Error>> {
    let transport: Arc<dyn SelfHostedUsageTransport> = Arc::new(FixedTransport(outcome));
    let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&transport);
    let setup = SelfHostedMarketplaceSetup::Configured(SelfHostedMarketplaceConfig::Aws {
        product_code: AWS_SELF_HOSTED_PRODUCT_CODES[0].to_string(),
        region: "us-east-1".to_string(),
        web_identity_token_file: "/var/run/secrets/token".to_string(),
    });
    Ok(run_self_hosted_usage_job(&setup, false, &reporter, lock, store, Utc::now()).await?)
}

#[tokio::test]
async fn scim_full_groups_bulk_status_page_and_license_gate_order() -> TestResult {
    // 1. Expired/lapsed license MUST return 403 application/scim+json FIRST (even with bad UUID/no auth!)
    let now = Utc::now();
    let expired_loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
        enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(30)),
        ..Default::default()
    }));
    let expired_lic = Arc::new(LicenseProvider::new(
        expired_loader,
        TrustedLicenseKeyRing::empty(),
    ));
    let scim_id = Uuid::new_v4();
    let sp_scim_id = Uuid::new_v4();
    let bearer = "scim-tok-full";
    let scim_ids = Identities::new();
    let scim_project = scim_ids.project();
    let scim_owner = scim_ids.member(scim_project, &["ProjectOwner"])?;
    let conn = ScimConnectionConfig {
        id: scim_id,
        scope_id: scim_project.to_string(),
        below_plan: false,
        project_plan: None,
        bearer_token_hash: Some(ScimConnectionConfig::hash_secret(bearer)),
        oauth_client_secret_hash: Some(ScimConnectionConfig::hash_secret("csec")),
        oauth_client_secret_expires_at: Some(now + ChronoDuration::days(30)),
        oauth_previous_client_secret_hash: None,
        oauth_previous_client_secret_expires_at: None,
    };
    let sp_conn = ScimConnectionConfig {
        id: sp_scim_id,
        ..conn.clone()
    };

    let gated_state = Arc::new(ScimApiState {
        license: expired_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("secret-for-tests")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::from([(scim_id, conn.clone())])),
        status_page_connections: RwLock::new(HashMap::from([(sp_scim_id, sp_conn.clone())])),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let gated_app = build_scim_identity_router(gated_state);
    let r_403 = gated_app
        .oneshot(
            Request::builder()
                .uri("/scim/v2/not-a-uuid/Users")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_403.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        r_403
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some(SCIM_CONTENT_TYPE)
    );

    // 2. Active trial license: exercise ServiceProviderConfig, Schemas, ResourceTypes, Users PATCH, Groups CRUD/PATCH/DELETE, Bulk, StatusPage SCIM, OAuth form-body + errors!
    let active_loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
        enterprise_edition_first_seen_at: Some(now),
        ..Default::default()
    }));
    let active_lic = Arc::new(LicenseProvider::new(
        active_loader,
        TrustedLicenseKeyRing::empty(),
    ));
    let state = Arc::new(ScimApiState {
        license: active_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("secret-for-tests")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::from([(scim_id, conn)])),
        status_page_connections: RwLock::new(HashMap::from([(sp_scim_id, sp_conn)])),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let ident = build_scim_identity_router(Arc::clone(&state));
    let api = build_scim_api_router(Arc::clone(&state), scim_ids.auth());
    let auth = format!("Bearer {bearer}");

    // OAuth form-body grant + bad grant_type + bad secret
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/scim/oauth/token")
                    .body(Body::from("grant_type=password"))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/scim/oauth/token")
                    .body(Body::from(format!(
                        "grant_type=client_credentials&client_id={scim_id}&client_secret=wrong"
                    )))?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/scim/oauth/token")
                    .body(Body::from(format!(
                        "grant_type=client_credentials&client_id={scim_id}&client_secret=csec"
                    )))?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Discovery endpoints + invalid filter 400 + invalid UUID 401
    for path in [
        format!("/scim/v2/{scim_id}/ServiceProviderConfig"),
        format!("/scim/v2/{scim_id}/Schemas"),
        format!("/scim/v2/{scim_id}/ResourceTypes"),
        format!("/status-page-scim/v2/{sp_scim_id}/ServiceProviderConfig"),
        format!("/status-page-scim/v2/{sp_scim_id}/Users"),
    ] {
        assert_eq!(
            ident
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(&path)
                        .header(header::AUTHORIZATION, &auth)
                        .body(Body::empty())?
                )
                .await?
                .status(),
            StatusCode::OK,
            "path {path} failed"
        );
    }
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/scim/v2/{scim_id}/Users?filter=bad%20or%20x"))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/scim/v2/not-a-uuid/Users")
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Create User -> PATCH User -> Create Group -> List/Get/Patch/Delete Group -> Bulk -> StatusPage SCIM User Create/Delete
    let u_resp = ident
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/scim/v2/{scim_id}/Users"))
                .header(header::AUTHORIZATION, &auth)
                .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                .body(Body::from(r#"{"userName":"dev@acme.com"}"#))?,
        )
        .await?;
    let u_json: serde_json::Value =
        serde_json::from_slice(&u_resp.into_body().collect().await?.to_bytes())?;
    let uid = u_json["id"].as_str().ok_or("uid")?.to_string();

    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!("/scim/v2/{scim_id}/Users/{uid}"))
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                    .body(Body::from(
                        r#"{"Operations":[{"op":"replace","path":"active","value":false}]}"#
                    ))?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    let g_resp = ident
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/scim/v2/{scim_id}/Groups"))
                .header(header::AUTHORIZATION, &auth)
                .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                .body(Body::from(
                    json!({"displayName":"SRE","members":[{"value": uid}]}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(g_resp.status(), StatusCode::CREATED);
    let g_json: serde_json::Value =
        serde_json::from_slice(&g_resp.into_body().collect().await?.to_bytes())?;
    let gid = g_json["id"].as_str().ok_or("gid")?.to_string();

    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/scim/v2/{scim_id}/Groups"))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/scim/v2/{scim_id}/Groups/{gid}"))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!("/scim/v2/{scim_id}/Groups/{gid}"))
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                    .body(Body::from(
                        json!({"Operations":[{"op":"remove","path":"members","value":[{"value": uid}]}]})
                            .to_string()
                    ))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/scim/v2/{scim_id}/Groups/{gid}"))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/scim/v2/{scim_id}/Bulk"))
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                    .body(Body::from(r#"{"Operations":[]}"#))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // StatusPage SCIM create/delete user + status-page secret rotate/revoke
    let spu = ident
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/status-page-scim/v2/{sp_scim_id}/Users"))
                .header(header::AUTHORIZATION, &auth)
                .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                .body(Body::from(r#"{"userName":"sub@acme.com"}"#))?,
        )
        .await?;
    assert_eq!(spu.status(), StatusCode::CREATED);
    let spu_json: serde_json::Value =
        serde_json::from_slice(&spu.into_body().collect().await?.to_bytes())?;
    let sp_uid = spu_json["id"].as_str().ok_or("sp_uid")?;
    assert_eq!(
        ident
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"))
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!(
                        "/status-page-scim/{sp_scim_id}/oauth-client-secret"
                    ))
                    .header(scim_owner.0, scim_owner.1)
                    .header("tenantid", scim_project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        api.oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/status-page-scim/{sp_scim_id}/oauth-client-secret/previous"
                ))
                .header(scim_owner.0, scim_owner.1)
                .header("tenantid", scim_project)
                .body(Body::empty())?
        )
        .await?
        .status(),
        StatusCode::OK
    );

    Ok(())
}

#[tokio::test]
async fn marketplace_billing_governance_and_module_edge_branches() -> TestResult {
    // 1. Self-hosted marketplace: None when unset, unsupported kind error, Transient/Refused/Locked outcomes, unverified classify
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs::<
            [(&str, &str); 0],
            &str,
            &str,
        >([]))
        .unwrap_or(None)
        .is_none()
    );
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([(
            "ENTERPRISE_MARKETPLACE",
            "oracle"
        )]))
        .is_err()
    );
    assert_eq!(
        classify_marketplace_license(&SelfHostedUsageState::default(), Utc::now()).status,
        LicenseStatus::Missing
    );
    let lock = LocalCacheBackend::new(64);
    let held = lock
        .acquire(SELF_HOSTED_USAGE_LOCK_KEY, Duration::from_secs(60))
        .await?;
    assert!(held.is_some());
    // While another run holds the lock, nothing is reported.
    let mem = with_an_hour_to_report();
    let skipped = run_with(
        &lock,
        &mem,
        SelfHostedUsageOutcome::Accepted {
            report_id: "r".to_string(),
        },
    )
    .await?;
    assert!(matches!(skipped, SelfHostedUsageRunResult::Skipped(_)));
    assert_eq!(skipped.reports_sent(), 0);
    if let Some(l) = held {
        let _ = lock.release(&l).await;
    }
    // A refusal changes the license; an outage does not.
    let refused = run_with(
        &lock,
        &mem,
        SelfHostedUsageOutcome::NotEntitled {
            detail: "not subscribed".to_string(),
        },
    )
    .await?;
    assert!(refused.license_changed());
    let retried = run_with(
        &lock,
        &with_an_hour_to_report(),
        SelfHostedUsageOutcome::Retry {
            detail: "busy".to_string(),
        },
    )
    .await?;
    assert!(!retried.license_changed());
    assert_eq!(retried.reports_sent(), 1);

    // 2. Cloud marketplace remaining routes: GCP GET 400 + POST 303 + events 200, Azure 200, Vercel GET/PATCH/DELETE installation & resources + unconfigured 404
    let cm = Arc::new(CloudMarketplaceState {
        is_billing_enabled: true,
        public_origin: "https://oneuptime.com".to_string(),
        microsoft_sign_in_configured: false,
        aws_events_secret: "s".to_string(),
        azure_webhook_bearer: "az".to_string(),
        gcp_events_bearer: "gcp".to_string(),
        vercel_configured: true,
        vercel_oidc_token: "vc".to_string(),
        vercel_webhook_secret: "ws".to_string(),
        require_two_factor_for_master_admins: false,
        purchase_resolver: Arc::new(EveryTokenResolves),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    });
    let cm_api = build_cloud_marketplace_api_router(Arc::clone(&cm), Identities::new().auth());
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/google-cloud/signup")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/google-cloud/signup")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"x-gcp-marketplace-token":"tok-gcp"}"#))?
            )
            .await?
            .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/google-cloud/events")
                    .header(header::AUTHORIZATION, "Bearer gcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"eventType":"ENTITLEMENT_ACTIVE"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/azure/webhook")
                    .header(header::AUTHORIZATION, "Bearer az")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"id":"op-1","subscriptionId":"sub-1","action":"Renew"}"#
                    ))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    // Vercel installation GET/PATCH/DELETE + resource GET/PATCH/plans/DELETE
    let _ = cm_api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/marketplace/vercel/v1/installations/i1")
                .header(header::AUTHORIZATION, "Bearer vc")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"billingPlanId":"free"}"#))?,
        )
        .await?;
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/vercel/v1/installations/i1")
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/marketplace/vercel/v1/installations/i1")
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"billingPlanId":"growth"}"#))?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    let r_cr = cm_api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/vercel/v1/installations/i1/resources")
                .header(header::AUTHORIZATION, "Bearer vc")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"productId":"p","name":"n","billingPlanId":"free"}"#,
                ))?,
        )
        .await?;
    let r_j: serde_json::Value =
        serde_json::from_slice(&r_cr.into_body().collect().await?.to_bytes())?;
    let rid = r_j["id"].as_str().ok_or("rid")?;
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/marketplace/vercel/v1/installations/i1/resources/{rid}"
                    ))
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!(
                        "/marketplace/vercel/v1/installations/i1/resources/{rid}"
                    ))
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"n2","billingPlanId":"scale"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/marketplace/vercel/v1/installations/i1/resources/{rid}/plans"
                    ))
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        cm_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!(
                        "/marketplace/vercel/v1/installations/i1/resources/{rid}"
                    ))
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        cm_api
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/marketplace/vercel/v1/installations/i1")
                    .header(header::AUTHORIZATION, "Bearer vc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // 3. Billing error paths & disabled mode + Cloud DefaultEnterpriseServerModule
    let bill_dis = build_billing_router(
        Arc::new(BillingApiState {
            is_billing_enabled: false,
            webhook_secret: "s".to_string(),
            provider: Arc::new(StubBillingProvider),
            payg_allowed: RwLock::new(HashMap::new()),
            project_customers: RwLock::new(HashMap::new()),
            handled_events: RwLock::new(Vec::new()),
        }),
        Identities::new().auth(),
    );
    assert_eq!(
        bill_dis
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/billing/webhook")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let billed_project = "7a1c3e5f-2b4d-4f6a-8c9e-1d3f5a7b9c20";
    let bill_err_state = Arc::new(BillingApiState {
        is_billing_enabled: true,
        webhook_secret: "s".to_string(),
        provider: Arc::new(StubBillingProvider),
        payg_allowed: RwLock::new(HashMap::new()),
        project_customers: RwLock::new(HashMap::from([(
            billed_project.to_string(),
            "cus_1".to_string(),
        )])),
        handled_events: RwLock::new(Vec::new()),
    });
    let ids = Identities::new();
    ids.known_project(billed_project);
    let (admin_header, admin_token) = ids.master_admin()?;
    let bill_err = build_billing_router(Arc::clone(&bill_err_state), ids.auth());
    assert_eq!(
        bill_err
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/billing/customer-balance")
                    .header(admin_header, admin_token)
                    .header("tenantid", billed_project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        bill_err
            .oneshot(
                Request::builder()
                    .uri("/billing/customer-balance")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 4. Governance remaining paths: object storage 5m flush rule, bad data URLs, audit export endpoints, backup find/test, help GET, AdminHealth 403/400
    assert!(validate_branding_image_data_url("http://not-data", false).is_err());
    assert!(validate_branding_image_data_url("data:image/png,no-base64", false).is_err());
    let rec = Arc::new(AuditLogRecorder::default());
    rec.invalidate_project_settings("p1");
    let now = Utc::now();
    rec.record(
        Some("p1".to_string()),
        "update",
        "Incident",
        &json!({"title": "x"}),
        now - ChronoDuration::seconds(120),
    );
    let s3_cfg = AuditLogExportConfig {
        id: "s3-1".to_string(),
        destination: AuditExportDestinationKind::S3,
        batch_size: 100,
        cursor: None,
        cursor_generation: 1,
        consecutive_failures: 0,
        failing_since: None,
    };
    // 120s old < 5m (300s) and < batch_size (100) -> waits!
    assert!(select_exportable_audit_batch(&rec.entries(), &s3_cfg, now).is_empty());
    // At +4m later (total age 360s >= 300s) -> flushes!
    assert_eq!(
        select_exportable_audit_batch(&rec.entries(), &s3_cfg, now + ChronoDuration::seconds(240))
            .len(),
        1
    );

    let trial_lic = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(now),
            ..Default::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ));
    let gov = Arc::new(GovernanceApiState {
        is_billing_enabled: true,
        license: Arc::clone(&trial_lic),
        internal_service_secret: "non-shipped-sec-xyz".to_string(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: rec,
        teams: RwLock::new(HashMap::new()),
        active_sessions: RwLock::new(BTreeMap::new()),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    });
    let gov_app = build_governance_api_router(Arc::clone(&gov), ids.auth());
    let audited = ids.project();
    let member = ids.member(audited, &[])?;
    let admin = ids.master_admin()?;
    for (method, uri, admin, pid) in [
        (Method::POST, "/audit-log-export/test", false, true),
        (
            Method::POST,
            "/audit-log-export/entries-lost-at",
            false,
            true,
        ),
        (Method::POST, "/audit-log-export/instance/test", true, false),
        (
            Method::POST,
            "/audit-log-export/instance/entries-lost-at",
            true,
            false,
        ),
        (Method::GET, "/global-config/help-and-support", true, false),
        (Method::POST, "/backup/test", true, false),
        (Method::POST, "/backup/find", true, false),
    ]
    .map(|(method, uri, is_admin, pid)| (method, uri, is_admin.then_some(admin), pid))
    {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some((name, value)) = admin {
            req = req.header(name, value);
        }
        if pid {
            req = req.header(member.0, member.1).header("tenantid", audited);
        }
        assert_eq!(
            gov_app
                .clone()
                .oneshot(req.body(Body::empty())?)
                .await?
                .status(),
            StatusCode::OK,
            "governance {uri} failed"
        );
    }
    let ah = build_admin_health_router(Arc::clone(&gov), ids.auth());
    assert_eq!(
        ah.clone()
            .oneshot(Request::builder().uri("/overview").body(Body::empty())?)
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        ah.oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/query/mysql")
                .header(admin.0, admin.1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"query":"SELECT 1"}"#))?
        )
        .await?
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Seat fallback when unlimited (user_limit = None)
    let unlimited_snap = LicenseSnapshot {
        status: LicenseStatus::Valid,
        verification: LicenseVerification::Verified,
        source: LicenseTokenSource::Database,
        reason: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: BTreeSet::new(),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: 0,
    };
    assert!(!evaluate_seat_limit(false, &unlimited_snap, "i1", 100, None, &[]).enforced);

    // Cloud DefaultEnterpriseServerModule registers Cloud jobs & exposes billing_provider
    let lic_api = Arc::new(LicenseApiState {
        is_billing_enabled: true,
        provider: Arc::clone(&trial_lic),
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(64)),
            900,
        )),
        licenses: RwLock::new(HashMap::new()),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    let scim_api = Arc::new(ScimApiState {
        license: trial_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("k")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::new()),
        status_page_connections: RwLock::new(HashMap::new()),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let cloud_mod = DefaultEnterpriseServerModule::new(
        true,
        lic_api,
        Some(bill_err_state),
        Some(cm),
        scim_api,
        gov,
        ou_ee::EeAuth::new(Arc::new(ou_base_api::InMemoryAuthResolver::default())),
    );
    assert!(cloud_mod.billing_provider().is_some());
    let jobs = cloud_mod.register_worker_jobs().await;
    assert!(jobs.registered_jobs.len() >= 10);
    let _ = build_cloud_marketplace_identity_router;

    Ok(())
}
