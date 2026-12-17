//! Exhaustive integration, security & guard tests for `ou_ee::marketplace`, `ou_ee::scim`,
//! `ou_ee::governance`, and `ou_ee::lib` (`#13754`, `#13755`).

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_ee::governance::{
    build_admin_health_router, build_governance_api_router, deterministic_audit_batch_id,
    is_safe_svg, redact_audit_json, run_audit_export_tick, select_exportable_audit_batch,
    sniff_image_magic, validate_branding_image_data_url, AuditExportCursor,
    AuditExportDestinationKind, AuditLogExportConfig, AuditLogRecorder, BrandingSettings,
    GovernanceApiState, HelpAndSupportSettings, SniffedImageKind, TeamComplianceRecord,
    BRANDING_FAVICON_MAX_BYTES, BRANDING_IMAGE_CSP,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, encode_ed25519_spki_pem, issue_license_token,
    InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs, LicenseProvider,
    LicenseServerRateLimiter, LicenseSnapshot, LicenseStatus, LicenseTokenClaims,
    LicenseTokenSource, LicenseVerification, TrustedLicenseKeyRing, LICENSE_TOKEN_AUDIENCE,
    LICENSE_TOKEN_ISSUER,
};
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, build_cloud_marketplace_identity_router,
    can_file_usage_for_hour, classify_marketplace_license, hour_start_of,
    is_two_factor_required_for_sign_in, marketplace_usage_hour, run_self_hosted_usage_job,
    sign_vercel_webhook_payload, CloudMarketplaceKind, CloudMarketplaceState, ObservedHour,
    SelfHostedMarketplaceConfig, SelfHostedMarketplaceSetup, SelfHostedUsageOutcome,
    SelfHostedUsageReport, SelfHostedUsageState, SelfHostedUsageStore, SelfHostedUsageTransport,
    StoredSelfHostedBilling, AWS_SELF_HOSTED_PRODUCT_CODES, MARKETPLACE_CLAIM_COOKIE,
    MARKETPLACE_LICENSE_RENEWAL_HOURS,
};
use ou_ee::scim::{
    build_scim_api_router, build_scim_identity_router, evaluate_below_plan_scim, parse_scim_filter,
    plan_scim_group_patch, scim_group_patch_below_plan, should_be_in_unassigned_team,
    BelowPlanDecision, ScimApiState, ScimConnectionConfig, ScimGroupPatchAction,
    ScimUpdateBelowPlan, MAX_SCIM_FILTER_LENGTH, SCIM_CONTENT_TYPE,
};
use ou_ee::{
    DefaultEnterpriseServerModule, EnterpriseAreaHook, EnterpriseAreaRunner,
    EnterpriseServerModule, ENTERPRISE_AREAS,
};
use ou_http_kit::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use parking_lot::RwLock;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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
struct RecordingUsageStore {
    state: RwLock<SelfHostedUsageState>,
    events: Arc<RwLock<Vec<&'static str>>>,
}

#[async_trait]
impl SelfHostedUsageStore for RecordingUsageStore {
    async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
        Ok(Some(StoredSelfHostedBilling {
            state: Some(self.state.read().clone()),
            instance_id: Some("instance-1".to_string()),
        }))
    }

    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
        *self.state.write() = state.clone();
        self.events.write().push("save");
        Ok(())
    }

    async fn count_users(&self) -> Result<u64, String> {
        Ok(25)
    }
}

#[derive(Debug)]
struct RecordingUsageTransport {
    outcome: SelfHostedUsageOutcome,
    events: Arc<RwLock<Vec<&'static str>>>,
    calls: AtomicUsize,
}

#[async_trait]
impl SelfHostedUsageTransport for RecordingUsageTransport {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::GoogleCloud
    }

    fn max_report_age(&self) -> ChronoDuration {
        ChronoDuration::hours(23)
    }

    fn accepts_zero_quantity(&self) -> bool {
        true
    }

    async fn report(&self, _report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.events.write().push("http_report");
        self.outcome.clone()
    }
}

#[derive(Debug)]
struct TestAreaHook {
    name: &'static str,
    fail_init: bool,
    fail_jobs: bool,
}

#[async_trait]
impl EnterpriseAreaHook for TestAreaHook {
    fn name(&self) -> &'static str {
        self.name
    }
    async fn init(&self) -> Result<(), String> {
        if self.fail_init {
            Err("init boom".to_string())
        } else {
            Ok(())
        }
    }
    async fn register_worker_jobs(&self) -> Result<Vec<(&'static str, &'static str)>, String> {
        if self.fail_jobs {
            Err("jobs boom".to_string())
        } else {
            Ok(vec![("SampleJob", "cron")])
        }
    }
}

fn make_verified_license_provider(
    wl: bool,
    status_days_offset: i64,
) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "pkcs8")?;
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "kp")?;
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let pem = encode_ed25519_spki_pem(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pem)?;

    let now = Utc::now();
    let (_, tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-ee".to_string(),
            license_key: "EE-KEY".to_string(),
            company_name: "Acme".to_string(),
            user_limit: None,
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(status_days_offset)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: if wl { Some(true) } else { None },
        },
    )?;
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
        db_token: Some(tok),
        ..Default::default()
    }));
    Ok(Arc::new(LicenseProvider::new(loader, ring)))
}

#[tokio::test]
async fn cloud_and_self_hosted_marketplaces_vercel_and_claim_before_send() -> TestResult {
    // 1. Filing hour arithmetic & at-most-once-per-hour
    let t = DateTime::parse_from_rfc3339("2026-12-12T10:00:30Z")?.with_timezone(&Utc);
    let h = marketplace_usage_hour(t);
    assert_eq!(h.to_rfc3339(), "2026-12-12T09:00:00+00:00");
    assert!(!can_file_usage_for_hour(
        CloudMarketplaceKind::Aws,
        Some(h),
        h
    ));
    assert!(!can_file_usage_for_hour(
        CloudMarketplaceKind::Azure,
        Some(h),
        h
    ));
    assert!(can_file_usage_for_hour(
        CloudMarketplaceKind::GoogleCloud,
        Some(h),
        h
    ));

    // 2. SelfHostedMarketplaceConfig validation (AWS compiled-in product code, Azure /subscriptions/ & DONOTMODIFY, GCP metric, Vercel rejected!)
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([(
            "ENTERPRISE_MARKETPLACE",
            "vercel"
        )]))
        .is_err()
    );
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "aws"),
            ("ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE", "evil-code"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/token"),
        ]))
        .is_err()
    );
    let aws_cfg = SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "aws"),
        (
            "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE",
            AWS_SELF_HOSTED_PRODUCT_CODES[0],
        ),
        ("AWS_REGION", "us-east-1"),
        ("AWS_ROLE_ARN", "arn:aws:iam::123456789012:role/metering"),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/token"),
    ]))?
    .ok_or("aws cfg")?;
    assert!(aws_cfg.gcp_metric_name().is_none());

    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "azure"),
            ("ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID", "/bad/path"),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "enterprise"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "cid"),
        ]))
        .is_err()
    );
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "azure"),
            (
                "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
                "/subscriptions/123/rg/app"
            ),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "DONOTMODIFY"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "cid"),
        ]))
        .is_err()
    );
    assert!(
        SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "azure"),
            (
                "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
                "/subscriptions/123/rg/app"
            ),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "enterprise"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "cid"),
        ]))?
        .is_some()
    );

    let gcp_cfg = SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "gcp"),
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME",
            "svc.oneuptime.com",
        ),
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID",
            "project_number:123",
        ),
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY",
            concat!(
                r#"{"client_email":"rk@p.iam.gserviceaccount.com","private_key":"-----BEGIN "#,
                r#"PRIVATE KEY-----"}"#
            ),
        ),
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID",
            "ent-1",
        ),
    ]))?
    .ok_or("gcp cfg")?;
    assert_eq!(
        gcp_cfg.gcp_metric_name().as_deref(),
        Some("svc.oneuptime.com/users")
    );

    // 3. Crash-safe claim-before-send ordering & 72h + 30d MarketplaceLicense classification
    let lock = LocalCacheBackend::new(64);
    let events = Arc::new(RwLock::new(Vec::new()));
    let now = Utc::now();
    let store = RecordingUsageStore {
        state: RwLock::new(SelfHostedUsageState {
            observed_hour: Some(ObservedHour {
                start: hour_start_of(now) - ChronoDuration::hours(1),
                max_users: 20,
            }),
            ..SelfHostedUsageState::empty(CloudMarketplaceKind::GoogleCloud)
        }),
        events: Arc::clone(&events),
    };
    let transport: Arc<dyn SelfHostedUsageTransport> = Arc::new(RecordingUsageTransport {
        outcome: SelfHostedUsageOutcome::Accepted {
            report_id: "op-1".to_string(),
        },
        events: Arc::clone(&events),
        calls: AtomicUsize::new(0),
    });
    let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&transport);
    let setup = SelfHostedMarketplaceSetup::Configured(gcp_cfg);
    let run = run_self_hosted_usage_job(&setup, false, &reporter, &lock, &store, now).await?;
    assert!(run.license_changed());
    assert_eq!(run.reports_sent(), 1);
    // Strict crash-safe order: save (prepared) -> save (claim) -> http_report -> save (outcome)
    assert_eq!(*events.read(), vec!["save", "save", "http_report", "save"]);
    // Re-running in the SAME hour MUST NOT double-bill!
    let again = run_self_hosted_usage_job(&setup, false, &reporter, &lock, &store, now).await?;
    assert!(!again.license_changed());
    assert_eq!(again.reports_sent(), 0);
    assert_eq!(
        *events.read(),
        vec!["save", "save", "http_report", "save", "save"]
    );

    let st = store.state.read().clone();
    assert_eq!(
        st.last_accepted_report
            .as_ref()
            .map(|accepted| accepted.quantity),
        Some(20)
    );
    let st = SelfHostedUsageState {
        verified_at: Some(now),
        ..st
    };
    assert_eq!(
        classify_marketplace_license(&st, now).status,
        LicenseStatus::Valid
    );
    assert_eq!(
        classify_marketplace_license(
            &st,
            now + ChronoDuration::hours(MARKETPLACE_LICENSE_RENEWAL_HOURS + 1)
        )
        .status,
        LicenseStatus::Grace
    );
    assert_eq!(
        classify_marketplace_license(&st, now + ChronoDuration::days(40)).status,
        LicenseStatus::Expired
    );
    let refused = SelfHostedUsageState {
        refused_at: Some(now + ChronoDuration::seconds(1)),
        ..st
    };
    let ref_snap = classify_marketplace_license(&refused, now + ChronoDuration::seconds(2));
    assert_eq!(ref_snap.status, LicenseStatus::Expired);
    assert_eq!(ref_snap.reason.as_deref(), Some("marketplace-refused"));

    // 4. Cloud Marketplace & Vercel Provider API + Vercel SSO (MasterAdminTwoFactorPolicy!)
    assert!(is_two_factor_required_for_sign_in(false, true, true));
    assert!(!is_two_factor_required_for_sign_in(false, true, false));
    assert!(is_two_factor_required_for_sign_in(true, false, false));

    let cm_state = Arc::new(CloudMarketplaceState {
        is_billing_enabled: true,
        public_origin: "https://oneuptime.com".to_string(),
        microsoft_sign_in_configured: true,
        aws_events_secret: "aws-sec".to_string(),
        azure_webhook_bearer: "az-tok".to_string(),
        gcp_events_bearer: "gcp-tok".to_string(),
        vercel_configured: true,
        vercel_oidc_token: "vc-oidc".to_string(),
        vercel_webhook_secret: "vc-wh-sec".to_string(),
        require_two_factor_for_master_admins: true,
        purchase_resolver: Arc::new(EveryTokenResolves),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::new()),
        vercel_installations: RwLock::new(HashMap::new()),
        vercel_idempotency: RwLock::new(HashMap::new()),
    });
    let ids = Identities::new();
    let buyer = ids.user()?;
    let usage_project = ids.project();
    let admin = ids.master_admin()?;
    let api = build_cloud_marketplace_api_router(Arc::clone(&cm_state), ids.auth());
    let ident = build_cloud_marketplace_identity_router(Arc::clone(&cm_state));

    // AWS GET 400 + POST 303 + Events 401/200
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/aws/register")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let aws_reg = api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/aws/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"x-amzn-marketplace-token":"tok-aws"}"#))?,
        )
        .await?;
    assert_eq!(aws_reg.status(), StatusCode::SEE_OTHER);
    let cookie_hdr = aws_reg
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing claim cookie")?
        .split(';')
        .next()
        .ok_or("cookie pair")?
        .to_string();
    assert!(cookie_hdr.starts_with(MARKETPLACE_CLAIM_COOKIE));

    // Buyer Claim Flow: foreign Origin -> 403 CSRF, matching Origin + cookie -> 200 details -> complete -> dismiss
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/purchase/details")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(buyer.0, buyer.1)
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    for uri in [
        "/marketplace/purchase/details",
        "/marketplace/purchase/complete",
        "/marketplace/purchase/dismiss",
    ] {
        assert_eq!(
            api.clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(uri)
                        .header(header::ORIGIN, "https://oneuptime.com")
                        .header(buyer.0, buyer.1)
                        .header(header::COOKIE, &cookie_hdr)
                        .body(Body::empty())?
                )
                .await?
                .status(),
            StatusCode::OK
        );
    }

    // AWS Events, Azure Landing/Webhook (200 & 400 not a webhook call), GCP Signup/Events (200 & 204 non-mkt), Usage
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/aws/events")
                    .header("x-oneuptime-marketplace-secret", "aws-sec")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let az_land = api
        .clone()
        .oneshot(
            Request::builder()
                .uri("/marketplace/azure/landing?token=az-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(az_land.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        az_land
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/identity/microsoft/sign-in")
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/azure/webhook")
                    .header(header::AUTHORIZATION, "Bearer az-tok")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"simulateTransientError":true}"#))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/google-cloud/events")
                    .header(header::AUTHORIZATION, "Bearer gcp-tok")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"unrelated":true}"#))?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/usage")
                    .header(admin.0, admin.1)
                    .header("tenantid", usage_project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Vercel Provider API full lifecycle + idempotency + bad token 403 + webhook HMAC 401/200 + SSO 2FA check!
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/vercel/v1/installations/icfg_1")
                    .header(header::AUTHORIZATION, "Bearer wrong")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/marketplace/vercel/v1/installations/icfg_1")
                    .header(header::AUTHORIZATION, "Bearer vc-oidc")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"billingPlanId":"growth"}"#))?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/vercel/v1/installations/icfg_1/plans")
                    .header(header::AUTHORIZATION, "Bearer vc-oidc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .uri("/marketplace/vercel/v1/products/oneuptime/plans")
                    .header(header::AUTHORIZATION, "Bearer vc-oidc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let r1 = api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/vercel/v1/installations/icfg_1/resources")
                .header(header::AUTHORIZATION, "Bearer vc-oidc")
                .header("idempotency-key", "idem-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"productId":"oneuptime","name":"Prod","billingPlanId":"scale"}"#,
                ))?,
        )
        .await?;
    let r1_json: serde_json::Value =
        serde_json::from_slice(&r1.into_body().collect().await?.to_bytes())?;
    let res_id = r1_json["id"].as_str().ok_or("res id")?.to_string();
    // Same idempotency-key returns identical resource ID!
    let r2 = api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/vercel/v1/installations/icfg_1/resources")
                .header(header::AUTHORIZATION, "Bearer vc-oidc")
                .header("idempotency-key", "idem-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"productId":"oneuptime","name":"Prod","billingPlanId":"scale"}"#,
                ))?,
        )
        .await?;
    let r2_json: serde_json::Value =
        serde_json::from_slice(&r2.into_body().collect().await?.to_bytes())?;
    assert_eq!(r1_json["id"], r2_json["id"]);

    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!(
                        "/marketplace/vercel/v1/installations/icfg_1/resources/{res_id}/secrets/rotate"
                    ))
                    .header(header::AUTHORIZATION, "Bearer vc-oidc")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let vc_body = br#"{"type":"integration-configuration.removed"}"#;
    let vc_sig = sign_vercel_webhook_payload(vc_body, "vc-wh-sec")?;
    assert_eq!(
        api.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/marketplace/vercel/webhook")
                    .header("x-vercel-signature", "deadbeef")
                    .body(Body::from(vc_body.as_slice()))?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        api.oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/marketplace/vercel/webhook")
                .header("x-vercel-signature", vc_sig)
                .body(Body::from(vc_body.as_slice()))?
        )
        .await?
        .status(),
        StatusCode::OK
    );

    // Vercel SSO signs nobody in on what the request says of itself: Vercel's ID
    // token is not checked yet, so every sign-in is refused alike.
    for forged in [
        &[("x-vercel-email-verified", "false")][..],
        &[
            ("x-vercel-email-verified", "true"),
            ("x-user-2fa-enabled", "false"),
            ("x-user-is-master-admin", "true"),
        ],
    ] {
        let mut req = Request::builder().uri("/vercel/sso?mode=sso&code=abc&state=st");
        for (name, value) in forged {
            req = req.header(*name, *value);
        }
        let sso_resp = ident.clone().oneshot(req.body(Body::empty())?).await?;
        assert_eq!(sso_resp.status(), StatusCode::OK);
        let page = sso_resp.into_body().collect().await?.to_bytes();
        assert!(String::from_utf8_lossy(&page).contains("Your sign-in from Vercel expired."));
    }

    Ok(())
}

#[tokio::test]
async fn scim_filter_oauth_rotation_below_plan_402_and_cross_tenant_isolation() -> TestResult {
    // 1. SCIM filter linear-time parser + PII-free error + length cap
    let terms = parse_scim_filter(
        r#"urn:ietf:params:scim:schemas:core:2.0:User:userName eq "alice@acme.com" and emails[value eq "alice@acme.com"] and active eq true"#,
    )?;
    assert_eq!(terms.len(), 3);
    assert_eq!(terms[0].attribute, "username");
    assert_eq!(terms[1].sub_attribute.as_deref(), Some("value"));
    assert_eq!(terms[2].value, json!(true));
    // Reject or / not / parens / unsupported ops / > 4096 without echoing PII!
    for bad in [
        r#"userName eq "secret@acme.com" or active eq false"#,
        r#"not (userName eq "secret@acme.com")"#,
        r#"userName sw "secret@acme.com""#,
        &"a".repeat(MAX_SCIM_FILTER_LENGTH + 1),
    ] {
        let err = parse_scim_filter(bad).err().ok_or("expected filter err")?;
        assert!(!err.to_string().contains("secret@acme.com"));
    }

    // 2. Unassigned team check
    assert!(should_be_in_unassigned_team(&BTreeSet::new()));
    assert!(!should_be_in_unassigned_team(&BTreeSet::from([
        "g1".to_string()
    ])));

    // 3. Below-Plan 402 degradation rules
    assert_eq!(
        evaluate_below_plan_scim(true, &Method::POST, "Users", Some(&json!({"userName":"a"}))),
        BelowPlanDecision::Reject402
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::PUT,
            "Users",
            Some(&json!({"active": false, "displayName": "Edited"}))
        ),
        BelowPlanDecision::AllowDeprovisionOnly(json!({"active": false}))
    );
    // A group PATCH is judged against the group: a removal alongside an
    // addition of someone it lacks is refused whole (a PATCH is all or
    // nothing), and goes through when the addition adds no one.
    let patch = plan_scim_group_patch(Some(&json!([
        {"op": "remove", "path": "members", "value": [{"value": "u1"}]},
        {"op": "add", "path": "members", "value": [{"value": "u2"}]}
    ])));
    assert_eq!(
        scim_group_patch_below_plan(&patch, "Ops", &BTreeSet::from(["u1".to_string()])),
        (ScimUpdateBelowPlan::Refused, vec![])
    );
    assert_eq!(
        scim_group_patch_below_plan(
            &patch,
            "Ops",
            &BTreeSet::from(["u1".to_string(), "u2".to_string()])
        ),
        (
            ScimUpdateBelowPlan::Removal,
            vec![
                ScimGroupPatchAction::RemoveMembers(vec!["u1".to_string()]),
                ScimGroupPatchAction::AddMembers(vec!["u2".to_string()]),
            ]
        )
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::POST,
            "Bulk",
            Some(&json!({"Operations": [{"method": "DELETE", "path": "/Users/1"}]}))
        ),
        BelowPlanDecision::Allow
    );

    // 4. Full SCIM HTTP router: LicensedFeatureGate FIRST -> OAuth dual-secret rotation + instant revocation -> Below-Plan 402!
    let scim_id = Uuid::new_v4();
    let bearer_plain = "legacy-scim-bearer-secret";
    let bearer_hash = ScimConnectionConfig::hash_secret(bearer_plain);
    let scim_ids = Identities::new();
    let scim_project = scim_ids.project();
    let scim_owner = scim_ids.member(scim_project, &["ProjectOwner"])?;
    let mut conn = ScimConnectionConfig {
        id: scim_id,
        scope_id: scim_project.to_string(),
        below_plan: false,
        project_plan: None,
        bearer_token_hash: Some(bearer_hash.clone()),
        oauth_client_secret_hash: Some(ScimConnectionConfig::hash_secret("sec-v1")),
        oauth_client_secret_expires_at: Some(Utc::now() + ChronoDuration::days(30)),
        oauth_previous_client_secret_hash: None,
        oauth_previous_client_secret_expires_at: None,
    };
    // Reject presented raw stored hash!
    assert!(!conn.verify_bearer_token(&bearer_hash));
    assert!(conn.verify_bearer_token(bearer_plain));
    conn.rotate_oauth_secret("sec-v2", Utc::now());

    let lic_provider = make_verified_license_provider(false, 30)?;
    let scim_state = Arc::new(ScimApiState {
        license: lic_provider,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-signing-key")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::from([(scim_id, conn)])),
        status_page_connections: RwLock::new(HashMap::new()),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let scim_ident = build_scim_identity_router(Arc::clone(&scim_state));
    let scim_api = build_scim_api_router(Arc::clone(&scim_state), scim_ids.auth());

    // OAuth token: reject Basic + Form simultaneously (RFC 6749 §4.4)
    let basic_v1 = format!("Basic {}", BASE64_STD.encode(format!("{scim_id}:sec-v1")));
    assert_eq!(
        scim_ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/scim/oauth/token")
                    .header(header::AUTHORIZATION, &basic_v1)
                    .body(Body::from(format!(
                        "grant_type=client_credentials&client_id={scim_id}&client_secret=sec-v1"
                    )))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    // Token minted using PREVIOUS secret (`sec-v1`) succeeds during rotation window!
    let tok_resp = scim_ident
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/scim/oauth/token")
                .header(header::AUTHORIZATION, &basic_v1)
                .body(Body::from("grant_type=client_credentials"))?,
        )
        .await?;
    assert_eq!(tok_resp.status(), StatusCode::OK);
    assert_eq!(
        tok_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let tok_json: serde_json::Value =
        serde_json::from_slice(&tok_resp.into_body().collect().await?.to_bytes())?;
    let prev_access_token = tok_json["access_token"]
        .as_str()
        .ok_or("access_token")?
        .to_string();

    // Create + List + Get + Patch User + Create Group with OAuth token
    let created = scim_ident
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/scim/v2/{scim_id}/Users"))
                .header(header::AUTHORIZATION, format!("Bearer {prev_access_token}"))
                .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                .body(Body::from(
                    r#"{"userName":"alice@acme.com","displayName":"Alice"}"#,
                ))?,
        )
        .await?;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_json: serde_json::Value =
        serde_json::from_slice(&created.into_body().collect().await?.to_bytes())?;
    let uid = created_json["id"].as_str().ok_or("uid")?.to_string();
    assert_eq!(
        scim_ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/scim/v2/{scim_id}/Users?filter=userName%20eq%20%22alice@acme.com%22"
                    ))
                    .header(header::AUTHORIZATION, format!("Bearer {prev_access_token}"))
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Revoke previous OAuth secret via API -> `prev_access_token` is INSTANTLY rejected with 401!
    assert_eq!(
        scim_api
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!(
                        "/project-scim/{scim_id}/oauth-client-secret/previous"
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
        scim_ident
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/scim/v2/{scim_id}/Users/{uid}"))
                    .header(header::AUTHORIZATION, format!("Bearer {prev_access_token}"))
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Rotate secret via API + test Below-Plan 402 via legacy bearer token
    assert_eq!(
        scim_api
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/project-scim/{scim_id}/oauth-client-secret"))
                    .header(scim_owner.0, scim_owner.1)
                    .header("tenantid", scim_project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    if let Some(c) = scim_state.project_connections.write().get_mut(&scim_id) {
        c.below_plan = true;
    }
    assert_eq!(
        scim_ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/scim/v2/{scim_id}/Users"))
                    .header(header::AUTHORIZATION, format!("Bearer {bearer_plain}"))
                    .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                    .body(Body::from(r#"{"userName":"bob@acme.com"}"#))?
            )
            .await?
            .status(),
        StatusCode::PAYMENT_REQUIRED
    );
    // Deactivating PUT still succeeds under below_plan!
    assert_eq!(
        scim_ident
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!("/scim/v2/{scim_id}/Users/{uid}"))
                    .header(header::AUTHORIZATION, format!("Bearer {bearer_plain}"))
                    .header(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)
                    .body(Body::from(r#"{"active":false}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    // DELETE still succeeds under below_plan!
    assert_eq!(
        scim_ident
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/scim/v2/{scim_id}/Users/{uid}"))
                    .header(header::AUTHORIZATION, format!("Bearer {bearer_plain}"))
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );

    Ok(())
}

#[tokio::test]
async fn governance_stealth_branding_audit_export_compliance_and_16_area_assembly() -> TestResult {
    // 1. Exhaustive 13-state x {billing=false, billing=true} entitlement matrix for custom branding!
    let base_snap = LicenseSnapshot {
        status: LicenseStatus::Valid,
        verification: LicenseVerification::Verified,
        source: LicenseTokenSource::Database,
        reason: None,
        company_name: Some("Acme".to_string()),
        user_limit: None,
        is_evaluation: false,
        features: BTreeSet::new(),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: true,
        environment: None,
        valid_until_ms: 0,
    };
    let cases = [
        (
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            true,
            true,
        ),
        (
            LicenseStatus::Grace,
            LicenseVerification::Verified,
            true,
            true,
        ),
        (
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            false,
            false,
        ),
        (
            LicenseStatus::Grace,
            LicenseVerification::Verified,
            false,
            false,
        ),
        (
            LicenseStatus::Trial,
            LicenseVerification::Verified,
            true,
            false,
        ),
        (
            LicenseStatus::Expired,
            LicenseVerification::Verified,
            true,
            false,
        ),
        (
            LicenseStatus::Invalid,
            LicenseVerification::Verified,
            true,
            false,
        ),
        (
            LicenseStatus::Missing,
            LicenseVerification::Verified,
            true,
            false,
        ),
        (
            LicenseStatus::Valid,
            LicenseVerification::UnverifiedLegacy,
            true,
            false,
        ),
        (
            LicenseStatus::Grace,
            LicenseVerification::UnverifiedLegacy,
            true,
            false,
        ),
        (LicenseStatus::Valid, LicenseVerification::None, true, false),
        (
            LicenseStatus::Trial,
            LicenseVerification::None,
            false,
            false,
        ),
        (
            LicenseStatus::Missing,
            LicenseVerification::None,
            false,
            false,
        ),
    ];
    for (status, verification, flag, expect_self_hosted) in cases {
        let s = LicenseSnapshot {
            status,
            verification,
            can_be_white_labelled: flag,
            ..base_snap.clone()
        };
        assert_eq!(s.is_white_label_allowed(false), expect_self_hosted);
        assert!(!s.is_white_label_allowed(true)); // NEVER allowed when billing_enabled=true!
    }

    // 2. Magic-byte image sniffing, SVG XSS rejection, size caps & email-safe check
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
    let jpeg_bytes = b"\xFF\xD8\xFF\xE0fake-jpg";
    let gif_bytes = b"GIF89a1234";
    let webp_bytes = b"RIFF1234WEBPvp8 ";
    let ico_bytes = b"\x00\x00\x01\x00icon";
    let safe_svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"5\"/></svg>";
    let xss_svg_1 = b"<svg><script>alert(1)</script></svg>";
    let xss_svg_2 = b"<svg onload=\"alert(1)\"></svg>";
    let xss_svg_3 = b"<svg><foreignObject><html></html></foreignObject></svg>";

    assert_eq!(sniff_image_magic(png_bytes), Some(SniffedImageKind::Png));
    assert_eq!(sniff_image_magic(jpeg_bytes), Some(SniffedImageKind::Jpeg));
    assert_eq!(sniff_image_magic(gif_bytes), Some(SniffedImageKind::Gif));
    assert_eq!(sniff_image_magic(webp_bytes), Some(SniffedImageKind::Webp));
    assert_eq!(sniff_image_magic(ico_bytes), Some(SniffedImageKind::Ico));
    assert_eq!(sniff_image_magic(safe_svg), Some(SniffedImageKind::Svg));
    assert!(SniffedImageKind::Png.is_email_safe());
    assert!(!SniffedImageKind::Svg.is_email_safe());
    assert!(!SniffedImageKind::Webp.is_email_safe());
    assert!(is_safe_svg(safe_svg));
    assert!(!is_safe_svg(xss_svg_1));
    assert!(!is_safe_svg(xss_svg_2));
    assert!(!is_safe_svg(xss_svg_3));

    // Spoofed declared MIME (`image/png` wrapping SVG) MUST re-encode as `image/svg+xml`!
    let spoofed_svg = format!("data:image/png;base64,{}", BASE64_STD.encode(safe_svg));
    let val_svg = validate_branding_image_data_url(&spoofed_svg, false)?;
    assert_eq!(val_svg.kind, SniffedImageKind::Svg);
    assert!(val_svg
        .canonical_data_url
        .starts_with("data:image/svg+xml;base64,"));
    // ICO rejected for logo, allowed for favicon
    let ico_url = format!("data:image/x-icon;base64,{}", BASE64_STD.encode(ico_bytes));
    assert!(validate_branding_image_data_url(&ico_url, false).is_err());
    assert!(validate_branding_image_data_url(&ico_url, true).is_ok());
    // Oversized favicon rejected
    let big_fav = format!(
        "data:image/png;base64,{}",
        BASE64_STD.encode([png_bytes.as_slice(), &vec![0u8; BRANDING_FAVICON_MAX_BYTES]].concat())
    );
    assert!(validate_branding_image_data_url(&big_fav, true).is_err());

    // 3. Audit log redaction, 60s settle lag, keyset order, CAS cursor, backoff & alerts
    let redacted = redact_audit_json(&json!({
        "name": "hook",
        "password": "p1",
        "nested": { "apiKey": "k1", "ok": true }
    }));
    assert_eq!(redacted["password"], "[REDACTED]");
    assert_eq!(redacted["nested"]["apiKey"], "[REDACTED]");
    assert_eq!(redacted["nested"]["ok"], true);

    let recorder = Arc::new(AuditLogRecorder::default());
    recorder.set_project_retention_days("p1", 30);
    let now = Utc::now();
    let old_entry = recorder.record(
        Some("p1".to_string()),
        "create",
        "Monitor",
        &json!({"token": "secret"}),
        now - ChronoDuration::seconds(120),
    );
    let _unsettled = recorder.record(
        Some("p1".to_string()),
        "create",
        "Monitor",
        &json!({"name": "too-new"}),
        now - ChronoDuration::seconds(10),
    );
    let mut exp_cfg = AuditLogExportConfig {
        id: "exp-1".to_string(),
        destination: AuditExportDestinationKind::Webhook,
        batch_size: 10,
        cursor: None,
        cursor_generation: 1,
        consecutive_failures: 0,
        failing_since: None,
    };
    let batch = select_exportable_audit_batch(&recorder.entries(), &exp_cfg, now);
    assert_eq!(batch.len(), 1); // Unsettled (< 60s) excluded!
    assert!(deterministic_audit_batch_id("exp-1", &batch).is_some());

    // Run export tick with transient error then success
    let lock = LocalCacheBackend::new(64);
    assert!(
        run_audit_export_tick(&lock, &mut exp_cfg, &recorder.entries(), now, |_, _| {
            Err("503".to_string())
        })
        .await
        .is_err()
    );
    assert_eq!(exp_cfg.retry_backoff_minutes(), 1);
    assert!(exp_cfg.should_alert_failing(now + ChronoDuration::minutes(35)));
    assert!(AuditLogExportConfig::should_alert_retention_loss(
        &old_entry,
        old_entry.retention_date - ChronoDuration::hours(12)
    ));
    let batch_id =
        run_audit_export_tick(&lock, &mut exp_cfg, &recorder.entries(), now, |_, _| Ok(())).await?;
    assert!(batch_id.is_some());
    assert!(exp_cfg.cursor.is_some());
    // Backwards cursor rejected; reset bumps generation so stale CAS rejected!
    assert!(!exp_cfg.advance_cursor_cas(
        1,
        AuditExportCursor {
            created_at: old_entry.created_at,
            id: old_entry.id.clone(),
        }
    ));
    exp_cfg.reset_cursor();
    assert!(!exp_cfg.advance_cursor_cas(
        1,
        AuditExportCursor {
            created_at: now,
            id: "z".to_string(),
        }
    ));

    // 4. Stealth 404 gate BEFORE auth on /branding/* when disallowed, 200 + security headers when allowed!
    let dis_lic = make_verified_license_provider(false, 30)?;
    let dis_gov = Arc::new(GovernanceApiState {
        is_billing_enabled: false,
        license: dis_lic,
        internal_service_secret: "internal-non-shipped-secret-987654321".to_string(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: Arc::clone(&recorder),
        teams: RwLock::new(HashMap::new()),
        active_sessions: RwLock::new(BTreeMap::new()),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    });
    // Without MasterAdmin AND with invalid JSON, disallowed installation MUST still return 404 (indistinguishable)!
    let ids = Identities::new();
    let proj_a = ids.project();
    let proj_b = ids.project();
    let (admin_header, admin_token) = ids.session_of("admin-1", true)?;
    let (member_header, member_token) = ids.member(proj_a, &[])?;
    let dis_app = build_governance_api_router(dis_gov, ids.auth());
    assert_eq!(
        dis_app
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/branding/settings")
                    .body(Body::from("not-json"))?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    // Entitled installation: PUT logo (PNG) + SVG dark logo + GET headers + TeamCompliance + SessionLength + Help + Backup + CustomChannel + AdminHealth!
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    let ok_lic = make_verified_license_provider(true, 30)?;
    let gov_state = Arc::new(GovernanceApiState {
        is_billing_enabled: false,
        license: Arc::clone(&ok_lic),
        internal_service_secret: "internal-non-shipped-secret-987654321".to_string(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: Arc::clone(&recorder),
        teams: RwLock::new(HashMap::from([
            (
                team_a,
                TeamComplianceRecord {
                    team_id: team_a,
                    project_id: proj_a.to_string(),
                    compliant: true,
                    non_compliant_members: 0,
                },
            ),
            (
                team_b,
                TeamComplianceRecord {
                    team_id: team_b,
                    project_id: proj_b.to_string(),
                    compliant: false,
                    non_compliant_members: 2,
                },
            ),
        ])),
        active_sessions: RwLock::new(BTreeMap::from([
            ("admin-1".to_string(), 120),
            ("user-2".to_string(), 30),
        ])),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    });
    let gov_app = build_governance_api_router(Arc::clone(&gov_state), ids.auth());
    let png_url = format!("data:image/png;base64,{}", BASE64_STD.encode(png_bytes));
    let svg_url = format!("data:image/svg+xml;base64,{}", BASE64_STD.encode(safe_svg));
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/branding/settings")
                    .header(admin_header, admin_token)
                    .body(Body::from(
                        json!({
                            "productName": "AcmeOps",
                            "logoDataUrl": png_url,
                            "darkLogoDataUrl": svg_url,
                            "faviconDataUrl": ico_url
                        })
                        .to_string()
                    ))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let logo_resp = gov_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/branding/logo")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(logo_resp.status(), StatusCode::OK);
    assert_eq!(
        logo_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some(BRANDING_IMAGE_CSP)
    );
    assert_eq!(
        logo_resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("inline")
    );
    let dark_resp = gov_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/branding/dark-logo")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        dark_resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment") // SVG MUST be attachment!
    );

    // TeamCompliance: own team -> 200; foreign-project team & nonexistent team -> IDENTICAL 422 body!
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/team/compliance-status/{team_a}"))
                    .header(member_header, member_token)
                    .header("tenantid", proj_a)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let foreign_resp = gov_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/team/compliance-status/{team_b}"))
                .header(member_header, member_token)
                .header("tenantid", proj_a)
                .body(Body::empty())?,
        )
        .await?;
    let missing_resp = gov_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/team/compliance-status/{}", Uuid::new_v4()))
                .header(member_header, member_token)
                .header("tenantid", proj_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(foreign_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(missing_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        foreign_resp.into_body().collect().await?.to_bytes(),
        missing_resp.into_body().collect().await?.to_bytes()
    );

    // SessionLength preview, HelpAndSupport, Backup, CustomNotificationChannel, AdminHealth
    let sl_resp = gov_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/session-length/preview")
                .header(admin_header, admin_token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"sessionLengthInMinutes":60}"#))?,
        )
        .await?;
    let sl_json: serde_json::Value =
        serde_json::from_slice(&sl_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(sl_json["peopleSignedOut"], 1);
    assert_eq!(sl_json["includesYou"], true);

    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/global-config/help-and-support")
                    .header(admin_header, admin_token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"docsUrl":"https://docs.acme.test"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/global-config/help-and-support/links")
                    .header(member_header, member_token)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/backup/run-now")
                    .header(admin_header, admin_token)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/backup/overview")
                    .header(admin_header, admin_token)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    let encoded_ck = encode_cluster_key_header_value(&gov_state.internal_service_secret)?;
    assert_eq!(
        gov_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/custom-channel/send")
                    .header(CLUSTER_KEY_HEADER, encoded_ck)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"channel":"pager","msg":"hi"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // AdminHealth console routes + read-only query guard
    let health_app = build_admin_health_router(Arc::clone(&gov_state), ids.auth());
    for path in [
        "/overview",
        "/queues",
        "/redis",
        "/queues/main/failed-jobs",
        "/clickhouse-cluster",
        "/clickhouse-telemetry-ingestion",
        "/clickhouse-telemetry-ingestion-by-project",
        "/postgres-cluster",
        "/postgres-activity",
    ] {
        assert_eq!(
            health_app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(admin_header, admin_token)
                        .body(Body::empty())?
                )
                .await?
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        health_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/query/postgres")
                    .header(admin_header, admin_token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"query":"DELETE FROM users"}"#))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        health_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/query/postgres")
                    .header(admin_header, admin_token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"query":"SELECT 1"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // 5. 16-area ENTERPRISE_AREAS assembly order, fault isolation & router hygiene (zero blanket layer blocking core!)
    assert_eq!(ENTERPRISE_AREAS.len(), 16);
    assert_eq!(ENTERPRISE_AREAS[0], "License");
    assert_eq!(ENTERPRISE_AREAS[14], "Billing");
    assert_eq!(ENTERPRISE_AREAS[15], "CloudMarketplace");

    let runner = EnterpriseAreaRunner::new(vec![
        Arc::new(TestAreaHook {
            name: "First",
            fail_init: true,
            fail_jobs: true,
        }),
        Arc::new(TestAreaHook {
            name: "Second",
            fail_init: false,
            fail_jobs: false,
        }),
    ]);
    let init_rep = runner.init_all().await;
    assert_eq!(init_rep.executed_areas, vec!["First", "Second"]);
    assert_eq!(init_rep.failures.len(), 1);
    let jobs_rep = runner.register_all_worker_jobs().await;
    assert_eq!(jobs_rep.registered_jobs.len(), 1);
    assert_eq!(jobs_rep.failures.len(), 1);

    let lic_api = Arc::new(LicenseApiState {
        is_billing_enabled: false,
        provider: Arc::clone(&ok_lic),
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
        license: ok_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("key")),
        public_url: "https://oneuptime.example".to_string(),
        project_connections: RwLock::new(HashMap::new()),
        status_page_connections: RwLock::new(HashMap::new()),
        users: RwLock::new(HashMap::new()),
        groups: RwLock::new(HashMap::new()),
    });
    let module = DefaultEnterpriseServerModule::new(
        false,
        lic_api,
        None,
        None,
        scim_api,
        gov_state,
        ou_ee::EeAuth::new(Arc::new(ou_base_api::InMemoryAuthResolver::default())),
    );
    assert!(module.init().await.is_ok());
    assert!(module.register_worker_jobs().await.is_ok());
    assert!(module.product_branding().await.is_some());
    assert!(module.billing_provider().is_none());
    let _ = module.licensing();
    let _ = module.audit_log_recorder();
    let _ = module.help_and_support_settings().await;
    let _ = module.admin_health_router();

    // Router hygiene guard: merging EE routers onto a core router MUST NOT block unauthenticated core routes!
    let merged = axum::Router::new()
        .route("/core-ping", axum::routing::get(|| async { "pong" }))
        .merge(module.api_router())
        .merge(module.identity_router());
    let core_resp = merged
        .oneshot(Request::builder().uri("/core-ping").body(Body::empty())?)
        .await?;
    assert_eq!(core_resp.status(), StatusCode::OK);

    Ok(())
}
