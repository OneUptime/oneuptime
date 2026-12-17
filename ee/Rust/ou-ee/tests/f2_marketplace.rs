//! Behaviour of `ou_ee::marketplace`: cloud marketplace and Vercel routes,
//! webhook signatures, the self-hosted configuration, usage job and license.

#[path = "support/identity.rs"]
mod identity;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_config::EnvSource;
use ou_ee::license::{LicenseStatus, LicenseVerification, GRACE_PERIOD_DAYS};
use ou_ee::marketplace::{
    build_cloud_marketplace_api_router, build_cloud_marketplace_identity_router,
    classify_marketplace_license, constant_time_secret_eq, is_two_factor_required_for_sign_in,
    marketplace_claim_key, run_self_hosted_usage_job, sign_vercel_webhook_payload,
    verify_vercel_webhook_signature, CloudMarketplaceKind, CloudMarketplaceState,
    MarketplaceAdapter, MarketplaceError, MarketplacePurchaseResolver,
    MarketplaceSubscriptionStatus, MarketplaceTokenRefusal, PendingMarketplaceClaim,
    ResolvedMarketplacePurchase, SelfHostedMarketplaceConfig, SelfHostedMarketplaceSetup,
    SelfHostedUsageOutcome, SelfHostedUsageReport, SelfHostedUsageState, SelfHostedUsageStore,
    SelfHostedUsageTransport, StoredSelfHostedBilling, MARKETPLACE_CLAIM_COOKIE,
    MARKETPLACE_LICENSE_RENEWAL_HOURS,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The project whose marketplace usage the state knows.
const USAGE_PROJECT: &str = "3e7a9c1b-5d2f-4a6e-8b0c-9f1e2d3c4b5a";

/// A claim token as the arrival routes issue one: 64 lowercase hex digits.
const CLAIM_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A marketplace that knows every token: each names the purchase of that id.
#[derive(Debug)]
struct EveryTokenResolves;

#[async_trait::async_trait]
impl MarketplacePurchaseResolver for EveryTokenResolves {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        Ok(ResolvedMarketplacePurchase {
            external_subscription_id: token.to_string(),
        })
    }
}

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
        purchase_resolver: Arc::new(EveryTokenResolves),
        claims: RwLock::new(HashMap::new()),
        project_usage: RwLock::new(HashMap::from([(
            USAGE_PROJECT.to_string(),
            json!({"projectId": USAGE_PROJECT, "items": [{"month": "2026-11", "totalInUSD": 12}]}),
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
    let ids = Identities::new();
    let project = ids.known_project(USAGE_PROJECT);
    let app = build_cloud_marketplace_api_router(marketplace_state(true, false), ids.auth());
    for permission in [
        "ProjectOwner",
        "ProjectAdmin",
        "ManageProjectBilling",
        "BillingAdmin",
        "BillingMember",
        "BillingViewer",
    ] {
        let member = ids.member(project, &[permission])?;
        let (status, body) = send(
            &app,
            request(
                Method::GET,
                "/marketplace/usage",
                &[member, tenant(project)],
                "",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{permission}");
        assert_eq!(body["projectId"], USAGE_PROJECT);
    }
    for permission in ["ProjectMember", "ReadProjectBilling", "Viewer"] {
        let member = ids.member(project, &[permission])?;
        let (status, body) = send(
            &app,
            request(
                Method::GET,
                "/marketplace/usage",
                &[member, tenant(project)],
                "",
            )?,
        )
        .await?;
        assert_eq!(
            (status, body),
            (StatusCode::FORBIDDEN, json!({ "error": USAGE_NOT_YOURS })),
            "{permission}"
        );
    }
    Ok(())
}

/// The usage route's refusal of someone who may not read the project's usage.
const USAGE_NOT_YOURS: &str = "You need Project Owner, Project Admin, Manage Billing or a billing role to view the project's marketplace usage.";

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
    let app =
        build_cloud_marketplace_api_router(marketplace_state(true, true), Identities::new().auth());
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

/// Stores a live claim on AWS purchase `aws-customer-1` for [`CLAIM_TOKEN`], and
/// answers the key it is stored under.
fn with_claim(state: &CloudMarketplaceState) -> Result<String, Box<dyn std::error::Error>> {
    let key = marketplace_claim_key(CLAIM_TOKEN).ok_or("a claim token")?;
    state.claims.write().insert(
        key.clone(),
        PendingMarketplaceClaim {
            marketplace: CloudMarketplaceKind::Aws,
            external_id: "aws-customer-1".to_string(),
            completed: false,
            expires_at: Utc::now() + ChronoDuration::hours(1),
        },
    );
    Ok(key)
}

/// Asks for the claim's details as a signed-in person holding the claim cookie,
/// with the browser headers given.
async fn purchase_details_status(
    app: &Router,
    browser_headers: &[(&str, &str)],
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let cookie = format!("{MARKETPLACE_CLAIM_COOKIE}={CLAIM_TOKEN}");
    let mut headers = vec![Identities::new().user()?, ("cookie", cookie.as_str())];
    headers.extend_from_slice(browser_headers);
    let (status, _) = send(
        app,
        request(Method::POST, "/marketplace/purchase/details", &headers, "")?,
    )
    .await?;
    Ok(status)
}

#[tokio::test]
async fn purchase_routes_refuse_pages_that_are_not_oneuptimes_own() -> TestResult {
    // SameOriginRequest.isForeignPageRequest, with the instance's origin
    // https://oneuptime.example.
    let state = marketplace_state(true, false);
    with_claim(&state)?;
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let ours = "https://oneuptime.example";
    let allowed: &[&[(&str, &str)]] = &[
        &[("origin", ours)],
        // An Origin is compared as the origin it names.
        &[("origin", "HTTPS://OneUptime.Example:443")],
        &[("origin", "https://oneuptime.example/billing")],
        &[("sec-fetch-site", "same-origin"), ("origin", ours)],
        &[("sec-fetch-site", " SAME-ORIGIN "), ("origin", ours)],
        // The visitor's own request (address bar, bookmark), and a request
        // from no browser at all, carry no Origin to refuse.
        &[("sec-fetch-site", "none")],
        &[],
        &[("origin", "")],
        // The Referer is not read.
        &[("referer", "https://evil.example/")],
    ];
    for headers in allowed {
        assert_eq!(
            purchase_details_status(&app, headers).await?,
            StatusCode::OK,
            "{headers:?}"
        );
    }
    let refused: &[&[(&str, &str)]] = &[
        // The browser says another page sent it, whatever else it says.
        &[("sec-fetch-site", "cross-site")],
        &[("sec-fetch-site", "same-site"), ("origin", ours)],
        &[
            ("sec-fetch-site", "cross-site"),
            ("referer", "https://oneuptime.example.evil.example/"),
        ],
        &[
            ("sec-fetch-site", "same-origin"),
            ("sec-fetch-site", "same-origin"),
            ("origin", ours),
        ],
        // An Origin that is not ours, or not an origin.
        &[("origin", "https://oneuptime.example.evil.example")],
        &[("origin", "http://oneuptime.example")],
        &[("origin", "https://oneuptime.example:8443")],
        &[("origin", "null")],
        &[("origin", "chrome-extension://abcdef")],
        &[("origin", "not a url")],
        &[("origin", ours), ("origin", ours)],
    ];
    for headers in refused {
        assert_eq!(
            purchase_details_status(&app, headers).await?,
            StatusCode::FORBIDDEN,
            "{headers:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn without_an_origin_of_its_own_the_instance_refuses_every_origin() -> TestResult {
    let mut unconfigured = marketplace_state(true, false);
    if let Some(state) = Arc::get_mut(&mut unconfigured) {
        state.public_origin = String::new();
    }
    with_claim(&unconfigured)?;
    let app = build_cloud_marketplace_api_router(unconfigured, Identities::new().auth());
    assert_eq!(
        purchase_details_status(&app, &[("origin", "https://oneuptime.example")]).await?,
        StatusCode::FORBIDDEN
    );
    assert_eq!(purchase_details_status(&app, &[]).await?, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn aws_events_are_taken_with_the_secret_eventbridge_is_told_to_send() -> TestResult {
    // AWS_EVENTS_SECRET_HEADER: the EventBridge connection sends the secret
    // as x-oneuptime-marketplace-secret (Utils/Marketplace/RELEASING.md).
    let app = build_cloud_marketplace_api_router(
        marketplace_state(true, false),
        Identities::new().auth(),
    );
    let event = r#"{"detail-type":"Purchase Agreement Created - Manufacturer","detail":{}}"#;
    let (status, body) = send(
        &app,
        request(
            Method::POST,
            "/marketplace/aws/events",
            &[("x-oneuptime-marketplace-secret", "aws-events-secret")],
            event,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"received": true}));
    for presented in [
        vec![("x-oneuptime-marketplace-secret", "aws-events-secre")],
        vec![("x-oneuptime-marketplace-secret", "")],
        vec![("x-aws-marketplace-secret", "aws-events-secret")],
        vec![],
    ] {
        let (status, _) = send(
            &app,
            request(Method::POST, "/marketplace/aws/events", &presented, event)?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{presented:?}");
    }
    Ok(())
}

#[test]
fn a_marketplace_secret_matches_only_itself() {
    assert!(constant_time_secret_eq("s3cret-value", "s3cret-value"));
    for presented in [
        "s3cret-valu",
        "s3cret-value!",
        "S3cret-value",
        " s3cret-value",
        "",
    ] {
        assert!(
            !constant_time_secret_eq(presented, "s3cret-value"),
            "{presented:?}"
        );
    }
    // With no secret configured nothing matches, not even nothing.
    assert!(!constant_time_secret_eq("", ""));
    assert!(!constant_time_secret_eq("anything", ""));
}

// ---------------------------------------------------------------------------
// Self-hosted marketplace configuration (SelfHostedMarketplaceConfig.ts)
// ---------------------------------------------------------------------------

/// A Google service account key as the reporting secret holds it (not a real key). Its PEM
/// markers are put together here, so no scan of the source takes it for a private key.
const GCP_REPORTING_KEY: &str = concat!(
    r#"{"type":"service_account","client_email":"reporter@acme-prod.iam.gserviceaccount.com","private_key":"-----BEGIN "#,
    r#"PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC-not-a-real-key\n-----END "#,
    r#"PRIVATE KEY-----\n","token_uri":"https://oauth2.googleapis.com/token"}"#
);

/// The environment of a GKE deployment, with `overrides` set over it
/// (an empty value removes the variable).
fn gcp_env(overrides: &[(&str, &str)]) -> EnvSource {
    env_with(
        &[
            ("ENTERPRISE_MARKETPLACE", "google-cloud"),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME",
                "oneuptime.endpoints.acme-prod.cloud.goog",
            ),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID",
                "project:acme-prod",
            ),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY",
                GCP_REPORTING_KEY,
            ),
            (
                "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID",
                "ent-1",
            ),
        ],
        overrides,
    )
}

fn env_with(base: &[(&str, &str)], overrides: &[(&str, &str)]) -> EnvSource {
    let mut pairs: std::collections::BTreeMap<&str, &str> = base.iter().copied().collect();
    for (key, value) in overrides {
        if value.is_empty() {
            pairs.remove(key);
        } else {
            pairs.insert(key, value);
        }
    }
    EnvSource::from_pairs(pairs)
}

#[test]
fn the_self_hosted_config_never_prints_the_google_reporting_key() -> TestResult {
    let config = SelfHostedMarketplaceConfig::from_env(&gcp_env(&[]))?.ok_or("configured")?;
    let printed = format!("{config:?}");
    assert!(!printed.contains("PRIVATE KEY"), "{printed}");
    assert!(!printed.contains("reporter@acme-prod"), "{printed}");
    // What it prints is what an admin needs to tell deployments apart.
    assert!(
        printed.contains("oneuptime.endpoints.acme-prod.cloud.goog"),
        "{printed}"
    );
    assert!(printed.contains("project:acme-prod"), "{printed}");
    // The other marketplaces hold no secret, and print every setting.
    let aws = SelfHostedMarketplaceConfig::Aws {
        product_code: "c8qvytt92i74r7bhzi6nxunsi".to_string(),
        region: "us-east-1".to_string(),
        web_identity_token_file: "/var/run/secrets/eks.amazonaws.com/serviceaccount/token"
            .to_string(),
    };
    assert_eq!(
        format!("{aws:?}"),
        "Aws { product_code: \"c8qvytt92i74r7bhzi6nxunsi\", region: \"us-east-1\", \
         web_identity_token_file: \"/var/run/secrets/eks.amazonaws.com/serviceaccount/token\" }"
    );
    let azure = SelfHostedMarketplaceConfig::Azure {
        resource_id: "/subscriptions/s1/resourceGroups/rg/providers/x/app".to_string(),
        plan_id: "enterprise".to_string(),
        client_id: "cid".to_string(),
    };
    assert_eq!(
        format!("{azure:?}"),
        "Azure { resource_id: \"/subscriptions/s1/resourceGroups/rg/providers/x/app\", \
         plan_id: \"enterprise\", client_id: \"cid\" }"
    );
    Ok(())
}

const IRSA_TOKEN_FILE: &str = "/var/run/secrets/eks.amazonaws.com/serviceaccount/token";

/// The environment EKS gives a pod whose service account has an IAM role,
/// with `overrides` set over it (an empty value removes the variable).
fn aws_env(overrides: &[(&str, &str)]) -> EnvSource {
    env_with(
        &[
            ("ENTERPRISE_MARKETPLACE", "aws"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_DEFAULT_REGION", "us-east-1"),
            (
                "AWS_ROLE_ARN",
                "arn:aws:iam::123456789012:role/oneuptime-metering",
            ),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", IRSA_TOKEN_FILE),
        ],
        overrides,
    )
}

fn configuration_error(
    result: Result<Option<SelfHostedMarketplaceConfig>, MarketplaceError>,
) -> Result<String, Box<dyn std::error::Error>> {
    match result {
        Err(MarketplaceError::Configuration(message)) => Ok(message),
        other => Err(format!("expected a configuration error, got {other:?}").into()),
    }
}

#[test]
fn aws_billing_needs_the_service_accounts_iam_role() -> TestResult {
    assert_eq!(
        SelfHostedMarketplaceConfig::from_env(&aws_env(&[]))?,
        Some(SelfHostedMarketplaceConfig::Aws {
            product_code: "c8qvytt92i74r7bhzi6nxunsi".to_string(),
            region: "us-east-1".to_string(),
            web_identity_token_file: IRSA_TOKEN_FILE.to_string(),
        })
    );
    // IAM roles for service accounts is the role ARN and the token file
    // together; EKS Pod Identity or keys in the environment are not it.
    for without in [
        &[("AWS_ROLE_ARN", "")][..],
        &[("AWS_WEB_IDENTITY_TOKEN_FILE", "")],
        &[("AWS_ROLE_ARN", "   ")],
        &[
            ("AWS_ROLE_ARN", ""),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", ""),
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                "http://169.254.170.23/v1/credentials",
            ),
            ("AWS_ACCESS_KEY_ID", "AKIAEXAMPLE"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
        ],
    ] {
        let message =
            configuration_error(SelfHostedMarketplaceConfig::from_env(&aws_env(without)))?;
        assert!(
            message.contains("has no IAM role"),
            "{without:?}: {message}"
        );
    }
    Ok(())
}

fn aws_region(overrides: &[(&str, &str)]) -> Result<String, Box<dyn std::error::Error>> {
    match SelfHostedMarketplaceConfig::from_env(&aws_env(overrides))? {
        Some(SelfHostedMarketplaceConfig::Aws { region, .. }) => Ok(region),
        other => Err(format!("expected AWS settings, got {other:?}").into()),
    }
}

#[test]
fn aws_usage_goes_to_the_region_the_pod_runs_in() -> TestResult {
    // MarketplaceAwsCredentials.getRegion: AWS_REGION, then AWS_DEFAULT_REGION
    // (both set by EKS), and ENTERPRISE_MARKETPLACE_AWS_REGION only when
    // neither names a Region. AWS takes usage only in the pod's own Region.
    assert_eq!(
        aws_region(&[("ENTERPRISE_MARKETPLACE_AWS_REGION", "eu-west-1")])?,
        "us-east-1"
    );
    assert_eq!(
        aws_region(&[("AWS_REGION", ""), ("AWS_DEFAULT_REGION", "eu-central-1")])?,
        "eu-central-1"
    );
    assert_eq!(
        aws_region(&[
            ("AWS_REGION", "not a region"),
            ("AWS_DEFAULT_REGION", "ap-southeast-2")
        ])?,
        "ap-southeast-2"
    );
    assert_eq!(
        aws_region(&[("AWS_REGION", " US-GOV-WEST-1 ")])?,
        "us-gov-west-1"
    );
    assert_eq!(
        aws_region(&[
            ("AWS_REGION", ""),
            ("AWS_DEFAULT_REGION", ""),
            ("ENTERPRISE_MARKETPLACE_AWS_REGION", "CA-CENTRAL-1"),
        ])?,
        "ca-central-1"
    );
    // isAwsRegion: two or three words and a one- or two-digit number, at most
    // 25 characters. Anything else names no Region.
    for not_a_region in [
        "",
        "mars-1",
        "us-east-123",
        "us-east-1a",
        "us-east-",
        "us--1",
        "eu-1east-1",
        "a-b-c-d-1",
        "abcdefghijklmnopqrstu-east-1",
    ] {
        let message = configuration_error(SelfHostedMarketplaceConfig::from_env(&aws_env(&[
            ("AWS_REGION", ""),
            ("AWS_DEFAULT_REGION", ""),
            ("ENTERPRISE_MARKETPLACE_AWS_REGION", not_a_region),
        ])))?;
        assert!(
            message.contains("has no AWS Region"),
            "{not_a_region}: {message}"
        );
    }
    Ok(())
}

fn azure_env(overrides: &[(&str, &str)]) -> EnvSource {
    env_with(
        &[
            ("ENTERPRISE_MARKETPLACE", "microsoft"),
            (
                "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
                "/subscriptions/0000/resourceGroups/rg/providers/Microsoft.KubernetesConfiguration/extensions/oneuptime",
            ),
            ("ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID", "enterprise"),
            ("ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID", "00000000-0000-0000-0000-000000000001"),
        ],
        overrides,
    )
}

#[test]
fn an_azure_resource_id_is_an_arm_id_in_any_case() -> TestResult {
    // ARM resource IDs are case-insensitive; Node lower-cases before it
    // looks for "/subscriptions/".
    let upper = "/SUBSCRIPTIONS/0000/resourceGroups/rg/providers/x/extensions/oneuptime";
    assert_eq!(
        SelfHostedMarketplaceConfig::from_env(&azure_env(&[(
            "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
            upper
        )]))?,
        Some(SelfHostedMarketplaceConfig::Azure {
            resource_id: upper.to_string(),
            plan_id: "enterprise".to_string(),
            client_id: "00000000-0000-0000-0000-000000000001".to_string(),
        })
    );
    let message = configuration_error(SelfHostedMarketplaceConfig::from_env(&azure_env(&[(
        "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
        "/resourceGroups/rg",
    )])))?;
    assert!(message.contains("ARM resource ID"), "{message}");
    Ok(())
}

fn gcp_settings(
    overrides: &[(&str, &str)],
) -> Result<(String, String, Option<String>), Box<dyn std::error::Error>> {
    match SelfHostedMarketplaceConfig::from_env(&gcp_env(overrides))? {
        Some(SelfHostedMarketplaceConfig::GoogleCloud {
            service_name,
            consumer_id,
            entitlement_id,
            ..
        }) => Ok((service_name, consumer_id, entitlement_id)),
        other => Err(format!("expected Google Cloud settings, got {other:?}").into()),
    }
}

#[test]
fn a_gke_deployment_bills_without_an_entitlement_id() -> TestResult {
    // readGoogleCloud: the entitlement id is shown only (`entitlementId ||
    // null`), and the Azure chart's DONOTMODIFY placeholder is Azure's alone.
    let none = gcp_settings(&[("ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID", "")])?;
    assert_eq!(
        none,
        (
            "oneuptime.endpoints.acme-prod.cloud.goog".to_string(),
            "project:acme-prod".to_string(),
            None
        )
    );
    assert_eq!(gcp_settings(&[])?.2.as_deref(), Some("ent-1"));
    assert_eq!(
        gcp_settings(&[(
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID",
            "DONOTMODIFY"
        )])?
        .2
        .as_deref(),
        Some("DONOTMODIFY")
    );
    // The service and the consumer are what a report is billed to.
    for (missing, words) in [
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME",
            "Service Control service",
        ),
        (
            "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID",
            "consumer-id key",
        ),
    ] {
        let message = configuration_error(SelfHostedMarketplaceConfig::from_env(&gcp_env(&[(
            missing, "",
        )])))?;
        assert!(message.contains(words), "{missing}: {message}");
    }
    Ok(())
}

fn reporting_key_result(
    key: &str,
) -> Result<Option<SelfHostedMarketplaceConfig>, MarketplaceError> {
    SelfHostedMarketplaceConfig::from_env(&gcp_env(&[(
        "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY",
        key,
    )]))
}

#[test]
fn the_google_reporting_key_must_be_a_service_account_key() -> TestResult {
    use base64::Engine;
    // GoogleCloudMarketplaceAPI.parseServiceAccountKey: the key's JSON, or
    // base64 of it, with a client_email and a private_key that is one.
    let standard = base64::engine::general_purpose::STANDARD.encode(GCP_REPORTING_KEY);
    let url_safe = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(GCP_REPORTING_KEY);
    let wrapped: Vec<String> = standard
        .as_bytes()
        .chunks(76)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect();
    let wrapped = wrapped.join("\n");
    for key in [GCP_REPORTING_KEY, &standard, &url_safe, &wrapped] {
        match reporting_key_result(key)? {
            Some(SelfHostedMarketplaceConfig::GoogleCloud { reporting_key, .. }) => {
                assert_eq!(reporting_key, key);
            }
            other => return Err(format!("expected Google Cloud settings, got {other:?}").into()),
        }
    }
    let array = base64::engine::general_purpose::STANDARD.encode("[1]");
    for not_a_key in [
        "rk",
        "DONOTMODIFY",
        "%%%",
        "{not json",
        "{}",
        concat!(
            r#"{"client_email":"","private_key":"-----BEGIN "#,
            r#"PRIVATE KEY-----"}"#
        ),
        concat!(
            r#"{"client_email":7,"private_key":"-----BEGIN "#,
            r#"PRIVATE KEY-----"}"#
        ),
        r#"{"client_email":"reporter@acme-prod.iam.gserviceaccount.com","private_key":"hunter2"}"#,
        r#"{"client_email":"reporter@acme-prod.iam.gserviceaccount.com"}"#,
        &array,
    ] {
        let message = configuration_error(reporting_key_result(not_a_key))?;
        assert!(
            message.contains("is not a service account key"),
            "{not_a_key}: {message}"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The marketplace license (MarketplaceLicense.classify)
// ---------------------------------------------------------------------------

fn at(unix_secs: i64) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    DateTime::from_timestamp(unix_secs, 0).ok_or_else(|| "timestamp".into())
}

#[test]
fn a_marketplace_license_is_valid_until_its_renewal_deadline_not_at_it() -> TestResult {
    let verified = at(1_796_083_200)?;
    let state = SelfHostedUsageState {
        verified_at: Some(verified),
        ..SelfHostedUsageState::default()
    };
    let expires = verified + ChronoDuration::hours(MARKETPLACE_LICENSE_RENEWAL_HOURS);
    let grace_ends = expires + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let millisecond = ChronoDuration::milliseconds(1);
    for (now, status) in [
        (verified, LicenseStatus::Valid),
        (expires - millisecond, LicenseStatus::Valid),
        // Node: valid while `now < expiresAt`; grace through `now <= graceEndsAt`.
        (expires, LicenseStatus::Grace),
        (grace_ends, LicenseStatus::Grace),
        (grace_ends + millisecond, LicenseStatus::Expired),
    ] {
        assert_eq!(
            classify_marketplace_license(&state, now).status,
            status,
            "{now}"
        );
    }
    Ok(())
}

#[test]
fn a_marketplace_license_is_the_marketplaces_word_not_a_verified_key() -> TestResult {
    // MarketplaceLicense.classify: verification "none" (no key was
    // verified) and reason "marketplace", or "marketplace-refused".
    let verified = at(1_796_083_200)?;
    let state = SelfHostedUsageState {
        verified_at: Some(verified),
        ..SelfHostedUsageState::default()
    };
    for days in [0, 4, 40] {
        let snapshot = classify_marketplace_license(&state, verified + ChronoDuration::days(days));
        assert_eq!(
            snapshot.verification,
            LicenseVerification::None,
            "day {days}"
        );
        assert_eq!(
            snapshot.reason.as_deref(),
            Some("marketplace"),
            "day {days}"
        );
    }
    let refused = SelfHostedUsageState {
        refused_at: Some(verified + ChronoDuration::hours(1)),
        ..state
    };
    let snapshot = classify_marketplace_license(&refused, verified + ChronoDuration::hours(2));
    assert_eq!(snapshot.status, LicenseStatus::Expired);
    assert_eq!(snapshot.verification, LicenseVerification::None);
    assert_eq!(snapshot.reason.as_deref(), Some("marketplace-refused"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Vercel provider API
// ---------------------------------------------------------------------------

const VERCEL_BEARER: &str = "Bearer vercel-oidc";

async fn vercel(
    app: &Router,
    method: Method,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut headers = vec![("authorization", VERCEL_BEARER)];
    headers.extend_from_slice(extra_headers);
    send(app, request(method, uri, &headers, body)?).await
}

const NEW_RESOURCE: &str = r#"{"productId":"oneuptime","name":"Checkout","billingPlanId":"free"}"#;

#[tokio::test]
async fn a_vercel_retry_answers_for_its_own_installations_resource() -> TestResult {
    // VercelMarketplaceProvider.provisionResource remembers a provisioning
    // by `${installationId}:${idempotencyKey}`, after finding the installation.
    let state = marketplace_state(true, true);
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    for installation in ["icfg_a", "icfg_b"] {
        let uri = format!("/marketplace/vercel/v1/installations/{installation}");
        let (status, _) = vercel(&app, Method::PUT, &uri, &[], "{}").await?;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let resources_of = |installation: &str| {
        format!("/marketplace/vercel/v1/installations/{installation}/resources")
    };
    let key = [("idempotency-key", "provision-1")];
    let (status, first) = vercel(
        &app,
        Method::POST,
        &resources_of("icfg_a"),
        &key,
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let first_id = first["id"].as_str().ok_or("resource id")?.to_string();

    // The same key from another installation is that installation's own
    // provisioning, and an installation that does not exist has none.
    let (status, other) = vercel(
        &app,
        Method::POST,
        &resources_of("icfg_b"),
        &key,
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(other["id"], first["id"]);
    let (status, _) = vercel(
        &app,
        Method::POST,
        &resources_of("icfg_gone"),
        &key,
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A retry in the same installation answers for the resource as it is now.
    let resource_uri = format!("{}/{first_id}", resources_of("icfg_a"));
    let (status, _) = vercel(
        &app,
        Method::PATCH,
        &resource_uri,
        &[],
        r#"{"name":"Renamed"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, retried) = vercel(
        &app,
        Method::POST,
        &resources_of("icfg_a"),
        &key,
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retried["id"], first["id"]);
    assert_eq!(retried["name"], "Renamed");

    // Once that resource is deleted, the key provisions a new one.
    let (status, _) = vercel(&app, Method::DELETE, &resource_uri, &[], "").await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, fresh) = vercel(
        &app,
        Method::POST,
        &resources_of("icfg_a"),
        &key,
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(fresh["id"], first["id"]);
    assert_eq!(fresh["name"], "Checkout");
    let installations = state.vercel_installations.read();
    let a = installations.get("icfg_a").ok_or("icfg_a")?;
    assert_eq!(a.resources.len(), 1);
    assert_eq!(
        installations.get("icfg_b").ok_or("icfg_b")?.resources.len(),
        1
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Marketplace landing routes
// ---------------------------------------------------------------------------

/// The claim id the response's cookie carries, after checking the redirect.
fn claim_redirect(
    resp: &axum::response::Response,
    location: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some(location)
    );
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .ok_or("set-cookie")?;
    let (pair, attributes) = cookie.split_once("; ").ok_or("cookie attributes")?;
    assert_eq!(attributes, "Path=/; HttpOnly; SameSite=Lax; Secure");
    let claim_id = pair
        .strip_prefix(&format!("{MARKETPLACE_CLAIM_COOKIE}="))
        .ok_or("claim cookie")?;
    Ok(claim_id.to_string())
}

#[tokio::test]
async fn a_buyer_arrives_holding_a_claim_cookie_for_the_purchase() -> TestResult {
    let state = marketplace_state(true, false);
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let arrivals = [
        (
            request(
                Method::POST,
                "/marketplace/aws/register",
                &[],
                r#"{"x-amzn-marketplace-token":"aws-registration"}"#,
            )?,
            "/accounts/marketplace",
            CloudMarketplaceKind::Aws,
            "aws-registration",
        ),
        (
            request(
                Method::GET,
                "/marketplace/azure/landing?token=azure-purchase",
                &[],
                "",
            )?,
            "/identity/microsoft/sign-in",
            CloudMarketplaceKind::Azure,
            "azure-purchase",
        ),
        (
            request(
                Method::GET,
                "/marketplace/azure/landing?token=azure-signed-in",
                &[Identities::new().user()?],
                "",
            )?,
            "/accounts/marketplace",
            CloudMarketplaceKind::Azure,
            "azure-signed-in",
        ),
        (
            request(
                Method::POST,
                "/marketplace/google-cloud/signup",
                &[],
                r#"{"x-gcp-marketplace-token":"gcp-jwt"}"#,
            )?,
            "/accounts/marketplace",
            CloudMarketplaceKind::GoogleCloud,
            "gcp-jwt",
        ),
    ];
    for (arrival, location, marketplace, external_id) in arrivals {
        let resp = app.clone().oneshot(arrival).await?;
        let claim_token = claim_redirect(&resp, location)?;
        let key = marketplace_claim_key(&claim_token).ok_or("a claim token")?;
        let claims = state.claims.read();
        let claim = claims.get(&key).ok_or("claim recorded")?;
        assert_eq!(claim.marketplace, marketplace);
        assert_eq!(claim.external_id, external_id);
        assert!(!claim.completed);
    }
    Ok(())
}

fn form_post(
    uri: &str,
    body: &str,
    content_type: &str,
) -> Result<Request<Body>, axum::http::Error> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body.to_string()))
}

#[tokio::test]
async fn aws_and_google_buyers_land_with_the_form_their_browser_posts() -> TestResult {
    // AWS and Google Cloud Marketplace send the buyer's browser to the
    // landing URL with an HTML form post (application/x-www-form-urlencoded);
    // Node reads req.body["x-amzn-marketplace-token"] / ["x-gcp-marketplace-token"]
    // from it, or from a JSON body.
    let state = marketplace_state(true, false);
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    for (uri, body, content_type, external_id) in [
        (
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=tok%2Bv1%2F%3D&utm=1",
            "application/x-www-form-urlencoded",
            "tok+v1/=",
        ),
        (
            "/marketplace/google-cloud/signup",
            "x-gcp-marketplace-token=eyJhbGciOiJSUzI1NiJ9.e30.sig",
            "application/x-www-form-urlencoded; charset=UTF-8",
            "eyJhbGciOiJSUzI1NiJ9.e30.sig",
        ),
        (
            "/marketplace/aws/register",
            r#"{"x-amzn-marketplace-token":"tok-json"}"#,
            "application/json",
            "tok-json",
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(form_post(uri, body, content_type)?)
            .await?;
        let claim_token = claim_redirect(&resp, "/accounts/marketplace")?;
        let key = marketplace_claim_key(&claim_token).ok_or("a claim token")?;
        let claims = state.claims.read();
        assert_eq!(
            claims.get(&key).ok_or("claim")?.external_id,
            external_id,
            "{uri}"
        );
    }
    // Without the token there is nothing to claim: 400, whatever was sent.
    for (uri, body, content_type) in [
        (
            "/marketplace/aws/register",
            "",
            "application/x-www-form-urlencoded",
        ),
        (
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=",
            "application/x-www-form-urlencoded",
        ),
        (
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=%20%20",
            "application/x-www-form-urlencoded",
        ),
        (
            "/marketplace/aws/register",
            r#"{"token":"wrong-field"}"#,
            "application/json",
        ),
        (
            "/marketplace/aws/register",
            r#"{"x-amzn-marketplace-token":7}"#,
            "application/json",
        ),
        ("/marketplace/aws/register", "not json", "application/json"),
        (
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=tok",
            "text/plain",
        ),
        (
            "/marketplace/google-cloud/signup",
            "",
            "application/x-www-form-urlencoded",
        ),
    ] {
        let (status, _) = send(&app, form_post(uri, body, content_type)?).await?;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{uri} {body:?} {content_type}"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The rest of the marketplace surface
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Adapter(CloudMarketplaceKind);

#[async_trait::async_trait]
impl MarketplaceAdapter for Adapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        self.0
    }
    fn is_configured(&self) -> bool {
        true
    }
    async fn activate(&self, _: &str) -> Result<(), MarketplaceError> {
        Ok(())
    }
    async fn report_usage(
        &self,
        _: &str,
        _: &str,
        _: u64,
        _: DateTime<Utc>,
    ) -> Result<String, MarketplaceError> {
        Ok(String::new())
    }
    async fn sync_status(
        &self,
        external_id: &str,
    ) -> Result<MarketplaceSubscriptionStatus, MarketplaceError> {
        Ok(MarketplaceSubscriptionStatus {
            marketplace: self.0,
            external_id: external_id.to_string(),
            status: "active".to_string(),
            plan_id: None,
        })
    }
}

#[test]
fn an_adapter_files_once_an_hour_where_its_marketplace_does() {
    assert!(Adapter(CloudMarketplaceKind::Aws).keeps_one_report_per_hour());
    assert!(Adapter(CloudMarketplaceKind::Azure).keeps_one_report_per_hour());
    assert!(!Adapter(CloudMarketplaceKind::GoogleCloud).keeps_one_report_per_hour());
    assert!(!Adapter(CloudMarketplaceKind::Vercel).keeps_one_report_per_hour());
}

#[test]
fn a_vercel_signature_needs_a_secret_and_hex() -> TestResult {
    let body = b"{}";
    let signature = sign_vercel_webhook_payload(body, "secret")?;
    assert!(!verify_vercel_webhook_signature(body, &signature, ""));
    assert!(!verify_vercel_webhook_signature(
        body,
        "not hex at all",
        "secret"
    ));
    assert!(!verify_vercel_webhook_signature(body, "", "secret"));
    Ok(())
}

#[test]
fn the_marketplace_setting_names_a_marketplace_or_none() -> TestResult {
    for unset in [vec![], vec![("ENTERPRISE_MARKETPLACE", "   ")]] {
        assert_eq!(
            SelfHostedMarketplaceConfig::from_env(&EnvSource::from_pairs(unset))?,
            None
        );
    }
    // Vercel sells OneUptime Cloud only: no self-hosted installation is billed there.
    for name in ["Vercel", "oracle"] {
        assert_eq!(
            SelfHostedMarketplaceConfig::read(&EnvSource::from_pairs([(
                "ENTERPRISE_MARKETPLACE",
                name
            )])),
            SelfHostedMarketplaceSetup::Incomplete {
                marketplace: None,
                problems: vec![format!(
                    "ENTERPRISE_MARKETPLACE is \"{name}\", which is not aws, azure or google-cloud."
                )],
            }
        );
    }
    // Each Azure setting is required, and the chart's placeholder is none.
    for (key, words) in [
        (
            "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
            "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID (global.azure.extension.resourceId) is not set. Azure sets it when it installs OneUptime from Microsoft Marketplace.",
        ),
        (
            "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID",
            "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID (global.azure.marketplace.planId) is not set.",
        ),
        (
            "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID",
            "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID (global.azure.identity.clientId) is not set.",
        ),
    ] {
        for unset in ["", "donotmodify"] {
            let message = configuration_error(SelfHostedMarketplaceConfig::from_env(
                &azure_env(&[(key, unset)]),
            ))?;
            assert_eq!(message, words);
        }
    }
    // Every problem is named at once, for the log and the admin dialog.
    assert_eq!(
        SelfHostedMarketplaceConfig::read(&EnvSource::from_pairs([("ENTERPRISE_MARKETPLACE", "azure")])),
        SelfHostedMarketplaceSetup::Incomplete {
            marketplace: Some(CloudMarketplaceKind::Azure),
            problems: vec![
                "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID (global.azure.extension.resourceId) is not set. Azure sets it when it installs OneUptime from Microsoft Marketplace.".to_string(),
                "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID (global.azure.marketplace.planId) is not set.".to_string(),
                "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID (global.azure.identity.clientId) is not set.".to_string(),
            ],
        }
    );
    // An AWS product code may only pick one of the compiled-in codes.
    let message = configuration_error(SelfHostedMarketplaceConfig::from_env(&aws_env(&[
        ("ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE", "cheaper-product"),
        ("AWS_ROLE_ARN", ""),
    ])))?;
    assert!(
        message.starts_with("ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE \"cheaper-product\" is not a OneUptime product on AWS Marketplace. OneUptime's Kubernetes service account has no IAM role"),
        "{message}"
    );
    assert!(matches!(
        SelfHostedMarketplaceConfig::from_env(&aws_env(&[(
            "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE",
            "c8qvytt92i74r7bhzi6nxunsi"
        )]))?,
        Some(SelfHostedMarketplaceConfig::Aws { .. })
    ));
    Ok(())
}

#[derive(Debug)]
struct BrokenLock;

#[async_trait::async_trait]
impl ou_cache::DistributedLock for BrokenLock {
    async fn acquire(
        &self,
        _: &str,
        _: std::time::Duration,
    ) -> Result<Option<ou_cache::LockLease>, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("valkey is down".to_string()))
    }
    async fn release(&self, _: &ou_cache::LockLease) -> Result<bool, ou_cache::CacheError> {
        Ok(false)
    }
}

#[derive(Debug, Default)]
struct UntouchedStore;

#[async_trait::async_trait]
impl SelfHostedUsageStore for UntouchedStore {
    async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
        Err("must not be loaded".to_string())
    }
    async fn save(&self, _: &SelfHostedUsageState) -> Result<(), String> {
        Err("must not be saved".to_string())
    }
    async fn count_users(&self) -> Result<u64, String> {
        Err("must not be counted".to_string())
    }
}

#[derive(Debug)]
struct UncalledTransport;

#[async_trait::async_trait]
impl SelfHostedUsageTransport for UncalledTransport {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Aws
    }
    fn max_report_age(&self) -> ChronoDuration {
        ChronoDuration::hours(5)
    }
    fn accepts_zero_quantity(&self) -> bool {
        true
    }
    async fn report(&self, _: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
        SelfHostedUsageOutcome::Retry {
            detail: "must not be sent".to_string(),
        }
    }
}

#[tokio::test]
async fn without_the_lock_no_usage_is_claimed_or_reported() -> TestResult {
    let transport: Arc<dyn SelfHostedUsageTransport> = Arc::new(UncalledTransport);
    assert_eq!(transport.marketplace(), CloudMarketplaceKind::Aws);
    assert_eq!(transport.max_report_age(), ChronoDuration::hours(5));
    assert!(transport.accepts_zero_quantity());
    assert_eq!(
        transport
            .report(&SelfHostedUsageReport {
                hour_start: Utc::now(),
                quantity: 1,
                idempotency_key: "k".to_string(),
            })
            .await
            .kind(),
        "retry"
    );
    let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&transport);
    let configured = SelfHostedMarketplaceConfig::from_env(&aws_env(&[]))?.ok_or("configured")?;
    let result = run_self_hosted_usage_job(
        &SelfHostedMarketplaceSetup::Configured(configured),
        false,
        &reporter,
        &BrokenLock,
        &UntouchedStore,
        Utc::now(),
    )
    .await;
    match result {
        Err(MarketplaceError::Transient(message)) => {
            assert_eq!(message, "lock error: cache backend error: valkey is down");
        }
        other => return Err(format!("expected a transient error, got {other:?}").into()),
    }
    // With the lock, a store that cannot be read stops the run before anything is sent.
    let failed = run_self_hosted_usage_job(
        &SelfHostedMarketplaceConfig::read(&aws_env(&[])),
        false,
        &reporter,
        &ou_cache::LocalCacheBackend::new(4),
        &UntouchedStore,
        Utc::now(),
    )
    .await;
    assert!(
        matches!(failed, Err(MarketplaceError::Transient(message)) if message == "must not be loaded")
    );
    Ok(())
}

#[test]
fn a_refusal_older_than_the_last_acceptance_is_overruled() -> TestResult {
    // MarketplaceLicense: refused only while `refusedAt >= verifiedAt`.
    let verified = at(1_796_083_200)?;
    let state = SelfHostedUsageState {
        verified_at: Some(verified),
        refused_at: Some(verified - ChronoDuration::hours(1)),
        ..SelfHostedUsageState::default()
    };
    let snapshot = classify_marketplace_license(&state, verified + ChronoDuration::hours(1));
    assert_eq!(snapshot.status, LicenseStatus::Valid);
    assert_eq!(snapshot.reason.as_deref(), Some("marketplace"));
    // Refused without ever being accepted: expired at once.
    let never = SelfHostedUsageState {
        refused_at: Some(verified),
        ..SelfHostedUsageState::default()
    };
    assert_eq!(
        classify_marketplace_license(&never, verified).status,
        LicenseStatus::Expired
    );
    Ok(())
}

#[test]
fn the_marketplace_state_prints_its_switches_only() {
    let state = marketplace_state(true, false);
    assert_eq!(
        format!("{state:?}"),
        "CloudMarketplaceState { is_billing_enabled: true, vercel_configured: false }"
    );
}

#[tokio::test]
async fn every_marketplace_route_is_absent_while_billing_is_off() -> TestResult {
    let app = build_cloud_marketplace_api_router(
        marketplace_state(false, true),
        Identities::new().auth(),
    );
    let routes = [
        (
            Method::POST,
            "/marketplace/aws/register",
            "x-amzn-marketplace-token=t",
        ),
        (Method::GET, "/marketplace/aws/register", ""),
        (Method::POST, "/marketplace/aws/events", "{}"),
        (Method::GET, "/marketplace/azure/landing?token=t", ""),
        (Method::POST, "/marketplace/azure/webhook", "{}"),
        (
            Method::POST,
            "/marketplace/google-cloud/signup",
            "x-gcp-marketplace-token=t",
        ),
        (Method::GET, "/marketplace/google-cloud/signup", ""),
        (Method::POST, "/marketplace/google-cloud/events", "{}"),
        (Method::POST, "/marketplace/purchase/details", ""),
        (Method::POST, "/marketplace/purchase/complete", ""),
        (Method::POST, "/marketplace/purchase/dismiss", ""),
        (Method::GET, "/marketplace/usage", ""),
        (Method::POST, "/marketplace/vercel/webhook", "{}"),
    ];
    for (method, uri, body) in routes {
        let content_type = if body.starts_with('{') {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        let req = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::CONTENT_TYPE, content_type)
            .header("x-master-admin", "true")
            .header("x-user-id", "u1")
            .header("projectid", "proj-1")
            .header("authorization", "Bearer azure-bearer")
            .body(Body::from(body.to_string()))?;
        let (status, _) = send(&app, req).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    let (status, body) = vercel(
        &app,
        Method::GET,
        "/marketplace/vercel/v1/products/oneuptime/plans",
        &[],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    Ok(())
}

#[tokio::test]
async fn landing_pages_opened_by_hand_say_where_to_start() -> TestResult {
    let app = build_cloud_marketplace_api_router(
        marketplace_state(true, false),
        Identities::new().auth(),
    );
    for (uri, words) in [
        (
            "/marketplace/aws/register",
            "Please open this page from AWS Marketplace.",
        ),
        (
            "/marketplace/google-cloud/signup",
            "Please open this page from Google Cloud Marketplace.",
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(request(Method::GET, uri, &[], "")?)
            .await?;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let html = resp.into_body().collect().await?.to_bytes();
        assert!(String::from_utf8_lossy(&html).contains(words), "{uri}");
    }
    for uri in [
        "/marketplace/azure/landing",
        "/marketplace/azure/landing?token=%20",
    ] {
        let (status, _) = send(&app, request(Method::GET, uri, &[], "")?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn azure_and_google_events_need_their_bearer() -> TestResult {
    let app = build_cloud_marketplace_api_router(
        marketplace_state(true, false),
        Identities::new().auth(),
    );
    let azure_call = r#"{"id":"op-1","subscriptionId":"sub-1","action":"Unsubscribe"}"#;
    for (uri, bearer, event) in [
        ("/marketplace/azure/webhook", "azure-bearer", azure_call),
        (
            "/marketplace/google-cloud/events",
            "gcp-bearer",
            r#"{"eventType":"x"}"#,
        ),
    ] {
        for wrong in ["", "Bearer wrong", "Basic azure-bearer", bearer] {
            let headers: Vec<(&str, &str)> = if wrong.is_empty() {
                vec![]
            } else {
                vec![("authorization", wrong)]
            };
            let (status, _) = send(&app, request(Method::POST, uri, &headers, event)?).await?;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} {wrong:?}");
        }
        let good = format!("Bearer {bearer}");
        let (status, body) = send(
            &app,
            request(Method::POST, uri, &[("authorization", &good)], event)?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(body, json!({"received": true}));
    }
    // A Pub/Sub message that is no marketplace event is acknowledged empty.
    for event in [r#"{"entitlement":{"id":"e1"}}"#, r#"{"other":1}"#] {
        let (status, _) = send(
            &app,
            request(
                Method::POST,
                "/marketplace/google-cloud/events",
                &[("authorization", "Bearer gcp-bearer")],
                event,
            )?,
        )
        .await?;
        let expected = if event.contains("entitlement") {
            StatusCode::OK
        } else {
            StatusCode::NO_CONTENT
        };
        assert_eq!(status, expected, "{event}");
    }
    Ok(())
}

async fn purchase(
    app: &Router,
    uri: &str,
    headers: &[(&str, &str)],
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    send(app, request(Method::POST, uri, headers, "")?).await
}

/// `refuseForeignPages`'s refusal.
const NOT_FROM_ONEUPTIME: &str = "This request did not come from OneUptime.";
/// `getClaimedPurchase`'s refusal of a browser that holds no live claim.
const NO_PURCHASE_WAITING: &str = "There is no marketplace purchase waiting to be set up in this browser. Open OneUptime from the marketplace you bought it on again.";
/// `requireUserAuthentication`'s refusal of nobody.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// The headers ou-ee once read as its caller, all claiming the most they can.
const FORGED: [Header; 4] = [
    ("x-master-admin", "true"),
    ("x-user-id", "a-user"),
    ("x-project-permissions", "ProjectOwner"),
    ("projectid", USAGE_PROJECT),
];

#[tokio::test]
async fn purchase_routes_act_for_a_signed_in_buyer_holding_the_claim() -> TestResult {
    let state = marketplace_state(true, false);
    let key = with_claim(&state)?;
    let ids = Identities::new();
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), ids.auth());
    let claim_cookie =
        format!("theme=dark; junk; {MARKETPLACE_CLAIM_COOKIE}={CLAIM_TOKEN}; other=2");
    let empty_cookie = format!("theme=dark; {MARKETPLACE_CLAIM_COOKIE}= ; other=2");
    let unknown_cookie = format!("{MARKETPLACE_CLAIM_COOKIE}=claim-unknown");
    // The forged headers name a project that exists, so nothing else refuses them.
    ids.known_project(USAGE_PROJECT);
    let buyer = ids.user()?;
    let project = ids.project();
    let project_key = ids.project_api_key(project, &["ProjectOwner"])?;
    for uri in [
        "/marketplace/purchase/details",
        "/marketplace/purchase/complete",
    ] {
        // Nobody, whatever headers they write, is told nothing of the claim.
        for headers in [
            vec![("cookie", claim_cookie.as_str())],
            [&FORGED[..], &[("cookie", claim_cookie.as_str())]].concat(),
        ] {
            let (status, body) = purchase(&app, uri, &headers).await?;
            assert_eq!(
                (status, body),
                (
                    StatusCode::UNAUTHORIZED,
                    json!({ "message": AUTHENTICATION_REQUIRED })
                ),
                "{uri}"
            );
        }
        for cookie in [
            None,
            Some(empty_cookie.as_str()),
            Some("theme=dark"),
            Some(unknown_cookie.as_str()),
        ] {
            let mut headers = vec![buyer];
            headers.extend(cookie.map(|c| ("cookie", c)));
            let (status, body) = purchase(&app, uri, &headers).await?;
            assert_eq!(
                (status, body),
                (
                    StatusCode::FORBIDDEN,
                    json!({ "error": NO_PURCHASE_WAITING })
                ),
                "{uri} {cookie:?}"
            );
        }
        // An API key is no buyer: the purchase is a person's to set up.
        let (status, body) =
            purchase(&app, uri, &[project_key, ("cookie", claim_cookie.as_str())]).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Please sign in." })
            ),
            "{uri}"
        );
    }
    let signed_in = [buyer, ("cookie", claim_cookie.as_str())];
    let (status, details) = purchase(&app, "/marketplace/purchase/details", &signed_in).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(details["externalId"], "aws-customer-1");
    let (status, completed) = purchase(&app, "/marketplace/purchase/complete", &signed_in).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(completed, json!({"completed": true, "marketplace": "AWS"}));
    assert!(state.claims.read().get(&key).ok_or("claim")?.completed);
    // Replaying complete with the same cookie is refused with 409 Conflict.
    let (replay_status, _) = purchase(&app, "/marketplace/purchase/complete", &signed_in).await?;
    assert_eq!(replay_status, StatusCode::CONFLICT);

    // Dismissing asks nobody who they are (Node's route has no user middleware):
    // without the claim's cookie it lets go of nothing.
    let (status, body) = purchase(&app, "/marketplace/purchase/dismiss", &[]).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    assert!(state.claims.read().contains_key(&key));
    let resp = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/marketplace/purchase/dismiss",
            &[("cookie", claim_cookie.as_str())],
            "",
        )?)
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(
            format!(
                "{MARKETPLACE_CLAIM_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
            )
            .as_str()
        )
    );
    assert!(!state.claims.read().contains_key(&key));
    // Another page's request is refused before anything else is looked at.
    for uri in [
        "/marketplace/purchase/details",
        "/marketplace/purchase/complete",
        "/marketplace/purchase/dismiss",
    ] {
        let (status, body) = purchase(&app, uri, &[("sec-fetch-site", "cross-site")]).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::FORBIDDEN,
                json!({ "message": NOT_FROM_ONEUPTIME })
            ),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn marketplace_usage_is_read_for_the_named_project() -> TestResult {
    let ids = Identities::new();
    let project = ids.known_project(USAGE_PROJECT);
    let other = ids.project();
    let app = build_cloud_marketplace_api_router(marketplace_state(true, false), ids.auth());
    let owner = ids.member(project, &["ProjectOwner"])?;
    let admin = ids.master_admin()?;
    for (headers, status, body) in [
        (
            &[][..],
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED }),
        ),
        (
            &FORGED[..],
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED }),
        ),
        // Someone who is no member of the project named holds nothing in it.
        (
            &[ids.user()?, tenant(project)],
            StatusCode::FORBIDDEN,
            json!({ "error": USAGE_NOT_YOURS }),
        ),
        (
            &[owner, tenant(other)],
            StatusCode::FORBIDDEN,
            json!({ "error": USAGE_NOT_YOURS }),
        ),
        (
            &[admin],
            StatusCode::FORBIDDEN,
            json!({ "error": "Choose a project first." }),
        ),
        (
            &[admin, tenant(other)],
            StatusCode::OK,
            json!({"projectId": other, "items": []}),
        ),
        (
            &[owner, tenant(project)],
            StatusCode::OK,
            json!({"projectId": USAGE_PROJECT, "items": [{"month": "2026-11", "totalInUSD": 12}]}),
        ),
    ] {
        let (got, answer) = send(
            &app,
            request(Method::GET, "/marketplace/usage", headers, "")?,
        )
        .await?;
        assert_eq!((got, answer), (status, body), "{headers:?}");
    }
    Ok(())
}

/// The Azure landing asks only whether someone is signed in
/// (`getPublicRouteUserMiddleware`): a session token it cannot use, or a blocked
/// person's, leaves the buyer anonymous rather than refused, and headers a client
/// writes sign nobody in. An API key is answered as itself.
#[tokio::test]
async fn the_azure_landing_reads_its_visitor_as_a_public_route_does() -> TestResult {
    let ids = Identities::new();
    ids.known_project(USAGE_PROJECT);
    let app = build_cloud_marketplace_api_router(marketplace_state(true, false), ids.auth());
    let blocked_id = uuid::Uuid::new_v4().to_string();
    let blocked = ids.session_of(&blocked_id, false)?;
    ids.resolver().block_user(blocked_id.as_str());
    let landing = "/marketplace/azure/landing?token=azure-purchase";
    for (headers, location) in [
        (&[][..], "/identity/microsoft/sign-in"),
        (&FORGED[..], "/identity/microsoft/sign-in"),
        (
            &[("authorization", "Bearer no-longer-a-session")],
            "/identity/microsoft/sign-in",
        ),
        (&[blocked], "/identity/microsoft/sign-in"),
        (&[ids.user()?], "/accounts/marketplace"),
    ] {
        let resp = app
            .clone()
            .oneshot(request(Method::GET, landing, headers, "")?)
            .await?;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{headers:?}");
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some(location),
            "{headers:?}"
        );
    }
    let (status, body) = send(
        &app,
        request(
            Method::GET,
            landing,
            &[("apikey", "6f1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f")],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "message": "Invalid API Key" })
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_vercel_provider_api_needs_vercels_bearer() -> TestResult {
    let app =
        build_cloud_marketplace_api_router(marketplace_state(true, true), Identities::new().auth());
    for authorization in [None, Some("Bearer wrong"), Some("vercel-oidc")] {
        let headers: Vec<(&str, &str)> = authorization
            .map(|a| ("authorization", a))
            .into_iter()
            .collect();
        let (status, body) = send(
            &app,
            request(
                Method::GET,
                "/marketplace/vercel/v1/products/oneuptime/plans",
                &headers,
                "",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{authorization:?}");
        assert_eq!(body["error"]["code"], "forbidden");
    }
    // Every route asks, before it reads or changes anything.
    let state = marketplace_state(true, true);
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let inst = "/marketplace/vercel/v1/installations/icfg_1";
    let (status, _) = vercel(&app, Method::PUT, inst, &[], "{}").await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, created) = vercel(
        &app,
        Method::POST,
        &format!("{inst}/resources"),
        &[],
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let resource = format!("{inst}/resources/{}", created["id"].as_str().ok_or("id")?);
    for (method, uri, body) in [
        (
            Method::PUT,
            inst.to_string(),
            r#"{"billingPlanId":"growth"}"#,
        ),
        (Method::GET, inst.to_string(), ""),
        (
            Method::PATCH,
            inst.to_string(),
            r#"{"billingPlanId":"growth"}"#,
        ),
        (Method::DELETE, inst.to_string(), ""),
        (Method::GET, format!("{inst}/plans"), ""),
        (Method::POST, format!("{inst}/resources"), NEW_RESOURCE),
        (Method::GET, resource.clone(), ""),
        (Method::PATCH, resource.clone(), r#"{"name":"Taken over"}"#),
        (Method::DELETE, resource.clone(), ""),
        (Method::GET, format!("{resource}/plans"), ""),
        (Method::POST, format!("{resource}/secrets/rotate"), ""),
    ] {
        let (status, reply) = send(
            &app,
            request(
                method.clone(),
                &uri,
                &[("authorization", "Bearer wrong")],
                body,
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(reply["error"]["code"], "forbidden");
    }
    {
        let installations = state.vercel_installations.read();
        let installation = installations.get("icfg_1").ok_or("installation kept")?;
        assert_eq!(installation.billing_plan_id, "free");
        let kept: Vec<(&str, u32)> = installation
            .resources
            .values()
            .map(|r| (r.name.as_str(), r.secret_version))
            .collect();
        assert_eq!(kept, vec![("Checkout", 1)]);
    }

    let unconfigured = build_cloud_marketplace_api_router(
        marketplace_state(true, false),
        Identities::new().auth(),
    );
    let (status, _) = vercel(
        &unconfigured,
        Method::GET,
        "/marketplace/vercel/v1/installations/i/plans",
        &[],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn vercel_installations_and_resources_round_trip() -> TestResult {
    let state = marketplace_state(true, true);
    let app = build_cloud_marketplace_api_router(Arc::clone(&state), Identities::new().auth());
    let inst = "/marketplace/vercel/v1/installations/icfg_1";
    // Every call on an installation that is not there is a 404.
    for (method, uri, body) in [
        (Method::GET, inst.to_string(), ""),
        (Method::PATCH, inst.to_string(), "{}"),
        (Method::POST, format!("{inst}/resources"), NEW_RESOURCE),
        (Method::GET, format!("{inst}/resources/res_x"), ""),
        (Method::PATCH, format!("{inst}/resources/res_x"), "{}"),
        (
            Method::POST,
            format!("{inst}/resources/res_x/secrets/rotate"),
            "",
        ),
    ] {
        let (status, reply) = vercel(&app, method.clone(), &uri, &[], body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(reply["error"]["code"], "not_found");
    }
    let (status, _) = vercel(
        &app,
        Method::DELETE,
        &format!("{inst}/resources/res_x"),
        &[],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // An installation without a plan is on the free plan; a plan given is kept.
    let (status, _) = vercel(&app, Method::PUT, inst, &[], "{}").await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, record) = vercel(&app, Method::GET, inst, &[], "").await?;
    assert_eq!(record["billingPlanId"], "free");
    let (status, _) = vercel(
        &app,
        Method::PUT,
        inst,
        &[],
        r#"{"billingPlanId":"growth"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, record) = vercel(&app, Method::GET, inst, &[], "").await?;
    assert_eq!(record["billingPlanId"], "growth");
    let (status, _) = vercel(
        &app,
        Method::PUT,
        "/marketplace/vercel/v1/installations/icfg_2",
        &[],
        r#"{"billingPlanId":"growth"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, record) = vercel(
        &app,
        Method::GET,
        "/marketplace/vercel/v1/installations/icfg_2",
        &[],
        "",
    )
    .await?;
    assert_eq!(record["billingPlanId"], "growth");
    for (body, plan) in [("{}", "growth"), (r#"{"billingPlanId":"free"}"#, "free")] {
        let (status, _) = vercel(&app, Method::PATCH, inst, &[], body).await?;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, record) = vercel(&app, Method::GET, inst, &[], "").await?;
        assert_eq!(record["billingPlanId"], plan);
    }
    for uri in [
        format!("{inst}/plans"),
        "/marketplace/vercel/v1/products/oneuptime/plans".to_string(),
        format!("{inst}/resources/res_x/plans"),
    ] {
        let (status, plans) = vercel(&app, Method::GET, &uri, &[], "").await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(plans["plans"][0]["id"], "free", "{uri}");
    }

    // A resource without an Idempotency-Key is made each time it is asked for.
    let (status, created) = vercel(
        &app,
        Method::POST,
        &format!("{inst}/resources"),
        &[],
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let id = created["id"].as_str().ok_or("id")?.to_string();
    let resource = format!("{inst}/resources/{id}");
    let (status, fetched) = vercel(&app, Method::GET, &resource, &[], "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched, created);
    let (status, patched) = vercel(
        &app,
        Method::PATCH,
        &resource,
        &[],
        r#"{"name":"Store","billingPlanId":"scale"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (patched["name"].clone(), patched["billingPlanId"].clone()),
        (json!("Store"), json!("scale"))
    );
    let (status, unchanged) = vercel(&app, Method::PATCH, &resource, &[], "{}").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged, patched);
    let (status, rotated) = vercel(
        &app,
        Method::POST,
        &format!("{resource}/secrets/rotate"),
        &[],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rotated, json!({"resourceId": id, "secretVersion": 2}));
    let (status, _) = vercel(
        &app,
        Method::POST,
        &format!("{inst}/resources"),
        &[("idempotency-key", "  ")],
        NEW_RESOURCE,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        state
            .vercel_installations
            .read()
            .get("icfg_1")
            .ok_or("inst")?
            .resources
            .len(),
        2
    );
    assert!(state.vercel_idempotency.read().is_empty());

    let (status, finalized) = vercel(&app, Method::DELETE, inst, &[], "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(finalized, json!({"finalized": true}));
    assert!(!state.vercel_installations.read().contains_key("icfg_1"));
    Ok(())
}

#[tokio::test]
async fn a_vercel_webhook_needs_vercels_signature() -> TestResult {
    let app =
        build_cloud_marketplace_api_router(marketplace_state(true, true), Identities::new().auth());
    let body = r#"{"type":"marketplace.invoice.paid"}"#;
    for signature in [None, Some("0".repeat(40))] {
        let headers: Vec<(&str, &str)> = signature
            .iter()
            .map(|s| ("x-vercel-signature", s.as_str()))
            .collect();
        let (status, reply) = send(
            &app,
            request(Method::POST, "/marketplace/vercel/webhook", &headers, body)?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply["error"]["code"], "invalid_signature");
    }
    let unconfigured = build_cloud_marketplace_api_router(
        marketplace_state(true, false),
        Identities::new().auth(),
    );
    let signature = sign_vercel_webhook_payload(body.as_bytes(), "vercel-client-secret")?;
    let (status, _) = send(
        &unconfigured,
        request(
            Method::POST,
            "/marketplace/vercel/webhook",
            &[("x-vercel-signature", &signature)],
            body,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

/// Who signs in from Vercel is what Vercel's ID token says (`VercelSignIn.ts`), and
/// that check is not ported: every sign-in is refused as Node refuses one whose
/// token it could not check, whatever the request says of itself.
#[tokio::test]
async fn vercel_sso_signs_nobody_in_on_what_the_request_says() -> TestResult {
    let sso = "/vercel/sso?mode=sso&code=c1&state=s1";
    let off = build_cloud_marketplace_identity_router(marketplace_state(false, true));
    let (status, _) = send(&off, request(Method::GET, sso, &[], "")?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let app = build_cloud_marketplace_identity_router(marketplace_state(true, true));
    for uri in [
        "/vercel/sso?mode=login&code=c1&state=s1",
        "/vercel/sso?mode=sso&state=s1",
        "/vercel/sso?mode=sso&code=%20&state=s1",
        "/vercel/sso?mode=sso&code=c1",
        "/vercel/sso?mode=sso&code=c1&state=%20",
    ] {
        let (status, _) = send(&app, request(Method::GET, uri, &[], "")?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
    for headers in [
        vec![],
        vec![("x-vercel-email-verified", "true")],
        vec![
            ("x-vercel-email-verified", "true"),
            ("x-user-2fa-enabled", "true"),
            ("x-user-is-master-admin", "true"),
        ],
    ] {
        let resp = app
            .clone()
            .oneshot(request(Method::GET, sso, &headers, "")?)
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::SET_COOKIE).is_none());
        let page = resp.into_body().collect().await?.to_bytes();
        let page = String::from_utf8_lossy(&page);
        assert!(
            page.contains("Your sign-in from Vercel expired."),
            "{headers:?}"
        );
        assert!(page.contains("Vercel's sign-in could not be checked. Open OneUptime from your Vercel dashboard again."));
    }
    // The second-factor policy a ported sign-in will ask (`MasterAdminTwoFactorRequirement`).
    assert!(is_two_factor_required_for_sign_in(true, false, false));
    assert!(is_two_factor_required_for_sign_in(false, true, true));
    assert!(!is_two_factor_required_for_sign_in(false, true, false));
    assert!(!is_two_factor_required_for_sign_in(false, false, true));
    Ok(())
}
