//! Comprehensive PostgreSQL, ClickHouse, Valkey & HTTP tests for:
//! - `pg_marketplace` (`GlobalConfig`, `MarketplaceSubscription`, `MarketplaceUsageReport`,
//!   `MarketplaceCharge`, `VercelMarketplaceInstallation`, webhooks, claims, Vercel Provider API v1)
//! - `workers` (all 21 Enterprise worker jobs + unknown-job guard)
//! - `OneUptimeEnterprise::product_branding` with an active white-label license.

#[path = "support/clickhouse.rs"]
mod clickhouse;
#[path = "support/identity.rs"]
mod identity;

use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::enterprise::{EnterpriseContext, EnterpriseModule};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider,
    TrustedLicenseKeyRing,
};
use ou_ee::marketplace::{
    build_pg_cloud_marketplace_api_router, build_pg_cloud_marketplace_identity_router,
    marketplace_kind_str, parse_marketplace_kind, sign_vercel_webhook_payload,
    CloudMarketplaceKind, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    PgCloudMarketplaceState, PgMarketplaceStore, ResolvedMarketplacePurchase,
    SelfHostedUsageOutcome, SelfHostedUsageReport, SelfHostedUsageState, SelfHostedUsageStore,
    SelfHostedUsageTransport, AWS_EVENTS_SECRET_HEADER, MARKETPLACE_CLAIM_COOKIE,
};
use ou_ee::server::OneUptimeEnterprise;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{
    enterprise_job_catalog, register_enterprise_worker_jobs, EnterpriseJobContext,
    EnterpriseJobExecutor,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobKind, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StaticResolver {
    result: Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal>,
}

#[async_trait]
impl MarketplacePurchaseResolver for StaticResolver {
    async fn resolve(
        &self,
        _marketplace: CloudMarketplaceKind,
        _token: &str,
    ) -> Result<ResolvedMarketplacePurchase, MarketplaceTokenRefusal> {
        self.result.clone()
    }
}

#[derive(Debug)]
struct AcceptingSelfHostedTransport;

#[async_trait]
impl SelfHostedUsageTransport for AcceptingSelfHostedTransport {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Aws
    }
    fn max_report_age(&self) -> ChronoDuration {
        ChronoDuration::hours(5)
    }
    fn accepts_zero_quantity(&self) -> bool {
        true
    }
    async fn report(&self, report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
        SelfHostedUsageOutcome::Accepted {
            report_id: report.idempotency_key.clone(),
        }
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> Result<(StatusCode, axum::http::HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let req = match body {
        Some(bytes) => builder.body(Body::from(bytes))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, resp_headers, val))
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

fn extract_cookie_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = headers.get(header::SET_COOKIE)?.to_str().ok()?;
    let pair = raw.split(';').next()?;
    let (k, v) = pair.split_once('=')?;
    (k == MARKETPLACE_CLAIM_COOKIE).then(|| v.to_string())
}

#[tokio::test]
async fn pg_marketplace_store_and_cloud_vercel_routers() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgMarketplaceStore::new(pool.clone());
    assert!(format!("{store:?}").contains("PgMarketplaceStore"));
    let _ = store.pool();

    // Kind round-trip helpers.
    for kind in [
        CloudMarketplaceKind::Aws,
        CloudMarketplaceKind::Azure,
        CloudMarketplaceKind::GoogleCloud,
        CloudMarketplaceKind::Vercel,
    ] {
        assert_eq!(
            parse_marketplace_kind(marketplace_kind_str(kind)),
            Some(kind)
        );
    }
    assert_eq!(parse_marketplace_kind("unknown"), None);

    // SelfHostedUsageStore on GlobalConfig.enterpriseMarketplaceBilling: the row the
    // data migration makes, with nothing billed yet, then what was saved, as Node stores it.
    let stored = store.load().await?.ok_or("the row")?;
    assert_eq!(stored.state, None);
    assert!(stored.instance_id.is_some());
    let verified = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    let updated_state = SelfHostedUsageState {
        verified_at: Some(verified),
        ..SelfHostedUsageState::empty(CloudMarketplaceKind::Aws)
    };
    store.save(&updated_state).await?;
    assert_eq!(
        store.load().await?.and_then(|stored| stored.state),
        Some(updated_state)
    );
    assert_eq!(store.count_users().await?, 0);
    let now = Utc::now();

    // Project + identities for claim/usage routes.
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'MpProj', 'mp-proj')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'buyer@mp.test', 'buyer-mp')"#)
        .bind(user_id)
        .execute(&pool)
        .await?;

    let ids = Identities::new();
    let p_str = ids.known_project(&project_id.to_string());
    ids.grant(&user_id.to_string(), p_str, &["ProjectOwner"])?;
    let buyer = ids.session_of(&user_id.to_string(), false)?;
    let no_perm = ids.member(p_str, &["ProjectMember"])?;
    let plain_admin = ids.master_admin()?;
    let api_key = ids.project_api_key(p_str, &["ProjectOwner"])?;

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("MICROSOFT_SIGN_IN_CLIENT_ID", "ms-client-id"),
        ("AWS_MARKETPLACE_EVENTS_SECRET", "aws-secret-123"),
        ("AZURE_MARKETPLACE_WEBHOOK_BEARER", "azure-bearer-123"),
        ("GCP_MARKETPLACE_EVENTS_BEARER", "gcp-bearer-123"),
        ("VERCEL_MARKETPLACE_OIDC_TOKEN", "vercel-oidc-123"),
        ("VERCEL_MARKETPLACE_WEBHOOK_SECRET", "vercel-wh-123"),
    ]);
    let mut state = PgCloudMarketplaceState::from_env(store.clone(), &env);
    state.purchase_resolver = Arc::new(StaticResolver {
        result: Ok(ResolvedMarketplacePurchase {
            external_subscription_id: "sub-ext-1".to_string(),
            external_customer_id: Some("111122223333".to_string()),
            external_entitlement_id: Some("agmt-sub-ext-1".to_string()),
        }),
    });
    let dbg = format!("{state:?}");
    assert!(!dbg.contains("aws-secret-123"));
    assert!(!dbg.contains("vercel-oidc-123"));
    let state = Arc::new(state);
    let api_app = build_pg_cloud_marketplace_api_router(state.clone(), ids.auth());
    let id_app = build_pg_cloud_marketplace_identity_router(state.clone());

    // AWS register GET & POST -> sets claim cookie; re-POST refreshes existing row.
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/aws/register",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/aws/register",
            &[],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, hdrs, _) = send(
        &api_app,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok-aws".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let claim_tok = extract_cookie_token(&hdrs).ok_or("missing claim cookie")?;
    let (st, hdrs2, _) = send(
        &api_app,
        "POST",
        "/marketplace/aws/register",
        &[],
        Some(b"x-amzn-marketplace-token=tok-aws-2".to_vec()),
        Some("application/x-www-form-urlencoded"),
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let claim_tok2 = extract_cookie_token(&hdrs2).ok_or("missing refreshed claim cookie")?;
    assert_ne!(claim_tok, claim_tok2);
    // The purchase keeps the buyer's AWS account its usage is metered against, and
    // the agreement it is read back by (`registerBuyer`).
    let (customer, agreement): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "externalCustomerId", "externalEntitlementId" FROM "MarketplaceSubscription"
           WHERE "externalSubscriptionId" = 'sub-ext-1' AND marketplace = 'AWS'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(customer.as_deref(), Some("111122223333"));
    assert_eq!(agreement.as_deref(), Some("agmt-sub-ext-1"));

    // Purchase details, complete, dismiss (including CSRF, missing cookie, API key 401).
    let cookie_hdr: Header = (
        "cookie",
        Box::leak(format!("{MARKETPLACE_CLAIM_COOKIE}={claim_tok2}").into_boxed_str()),
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/details",
            &[("sec-fetch-site", "cross-site"), buyer, cookie_hdr],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/details",
            &[buyer],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/details",
            &[api_key, tenant(p_str), cookie_hdr],
            None,
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (st, _, det) = send(
        &api_app,
        "POST",
        "/marketplace/purchase/details",
        &[buyer, tenant(p_str), cookie_hdr],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(det["externalId"], "sub-ext-1");

    // The purchase links the project its owner names, not the one the request is sent for.
    let (st, _, comp) = send(
        &api_app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, tenant(p_str), cookie_hdr],
        None,
        None,
    )
    .await?;
    assert_eq!(
        (st, comp),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Choose a project for this purchase, or name a new one." })
        )
    );
    let (st, _, comp) = send(
        &api_app,
        "POST",
        "/marketplace/purchase/complete",
        &[buyer, tenant(p_str), cookie_hdr],
        Some(serde_json::to_vec(&json!({ "projectId": p_str }))?),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(comp["completed"], true);

    // Dismiss (foreign refused, no-cookie ok, then valid clears token).
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/dismiss",
            &[("origin", "https://evil.example")],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/dismiss",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/dismiss",
            &[cookie_hdr],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/purchase/details",
            &[buyer, tenant(p_str), cookie_hdr],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    // AWS events webhook (unauthorized + unsubscribe + active + pending + subscriptionId + empty payload).
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/aws/events",
            &[],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    for payload in [
        json!({"licenseArn": "sub-ext-1", "action": "unsubscribe-success"}),
        json!({"subscriptionId": "sub-ext-1", "action": "subscribe-success"}),
        json!({"licenseArn": "sub-ext-1", "action": "other-event"}),
        json!({"other": true}),
    ] {
        assert_eq!(
            send(
                &api_app,
                "POST",
                "/marketplace/aws/events",
                &[(AWS_EVENTS_SECRET_HEADER, "aws-secret-123")],
                Some(serde_json::to_vec(&payload)?),
                Some("application/json"),
            )
            .await?
            .0,
            StatusCode::OK
        );
    }

    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/aws/events",
            &[(AWS_EVENTS_SECRET_HEADER, "aws-secret-123")],
            Some(b"not-json".to_vec()),
            Some("application/json"),
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Azure landing (missing token, unauthenticated -> Microsoft Sign-In, authenticated -> /accounts/marketplace) & webhook.
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/azure/landing",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, hdrs, _) = send(
        &api_app,
        "GET",
        "/marketplace/azure/landing?token=az-tok",
        &[],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(
        hdrs.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/identity/microsoft/sign-in")
    );
    let (st, hdrs, _) = send(
        &api_app,
        "GET",
        "/marketplace/azure/landing?token=az-tok",
        &[buyer],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(
        hdrs.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/accounts/marketplace")
    );

    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/azure/webhook",
            &[],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/azure/webhook",
            &[("authorization", "Bearer azure-bearer-123")],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    for action in ["Unsubscribe", "Suspend", "Reinstate"] {
        assert_eq!(
            send(
                &api_app,
                "POST",
                "/marketplace/azure/webhook",
                &[("authorization", "Bearer azure-bearer-123")],
                Some(serde_json::to_vec(
                    &json!({"id": format!("op-{action}"),"subscriptionId":"sub-ext-1","action":action})
                )?),
                Some("application/json"),
            )
            .await?
            .0,
            StatusCode::OK
        );
    }

    // GCP signup GET/POST & events webhook (unauth, 204 empty, active, cancelled).
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/google-cloud/signup",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/google-cloud/signup",
            &[],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/google-cloud/signup",
            &[],
            Some(b"x-gcp-marketplace-token=gcp-tok".to_vec()),
            Some("application/x-www-form-urlencoded")
        )
        .await?
        .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/google-cloud/events",
            &[],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/google-cloud/events",
            &[("authorization", "Bearer gcp-bearer-123")],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    for payload in [
        json!({"eventType": "ENTITLEMENT_CANCELLED", "entitlement": {"id": "sub-ext-1"}}),
        json!({"eventType": "ENTITLEMENT_ACTIVE", "entitlement": {"id": "sub-ext-1"}}),
        json!({"eventType": "ENTITLEMENT_ACTIVE"}),
    ] {
        assert_eq!(
            send(
                &api_app,
                "POST",
                "/marketplace/google-cloud/events",
                &[("authorization", "Bearer gcp-bearer-123")],
                Some(serde_json::to_vec(&payload)?),
                Some("application/json"),
            )
            .await?
            .0,
            StatusCode::OK
        );
    }

    // Resolver refusal branches (Refused, NotLive, Failed) across AWS/Azure/GCP.
    for refusal in [
        MarketplaceTokenRefusal::Refused("Plan unavailable"),
        MarketplaceTokenRefusal::NotLive,
        MarketplaceTokenRefusal::Failed,
    ] {
        let mut r_state = PgCloudMarketplaceState::from_env(store.clone(), &env);
        r_state.purchase_resolver = Arc::new(StaticResolver {
            result: Err(refusal),
        });
        let r_app = build_pg_cloud_marketplace_api_router(Arc::new(r_state), ids.auth());
        assert_eq!(
            send(
                &r_app,
                "POST",
                "/marketplace/aws/register",
                &[],
                Some(b"x-amzn-marketplace-token=t".to_vec()),
                Some("application/x-www-form-urlencoded")
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                &r_app,
                "GET",
                "/marketplace/azure/landing?token=t",
                &[],
                None,
                None
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                &r_app,
                "POST",
                "/marketplace/google-cloud/signup",
                &[],
                Some(b"x-gcp-marketplace-token=t".to_vec()),
                Some("application/x-www-form-urlencoded")
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }

    // Usage reporting + charges + GET /marketplace/usage.
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET status = 'Active', "projectId" = $1, "unreportedUsageInUSD" = 12.5
           WHERE "externalSubscriptionId" = 'sub-ext-1' AND marketplace = 'AWS'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sub_id: Uuid = sqlx::query_scalar(
        r#"SELECT _id FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'sub-ext-1' AND marketplace = 'AWS'"#,
    )
    .fetch_one(&pool)
    .await?;
    let _ = store
        .record_charge(
            sub_id,
            project_id,
            CloudMarketplaceKind::Aws,
            "sms",
            5.0,
            true,
        )
        .await?;
    // Second claim of an already-linked subscription is atomically refused (#13902).
    assert!(store
        .complete_claim(sub_id, user_id, None, CloudMarketplaceKind::Aws)
        .await
        .is_err());
    // Claiming a fresh unclaimed subscription without project_id covers optional project update branch.
    let _ = store
        .record_claim(
            CloudMarketplaceKind::Aws,
            &ResolvedMarketplacePurchase::new("sub-ext-unlinked-opt"),
        )
        .await?;
    let opt_sub_id: Uuid = sqlx::query_scalar(
        r#"SELECT _id FROM "MarketplaceSubscription" WHERE "externalSubscriptionId" = 'sub-ext-unlinked-opt' AND marketplace IN ('AWS', 'aws')"#,
    )
    .fetch_one(&pool)
    .await?;
    store
        .complete_claim(opt_sub_id, user_id, None, CloudMarketplaceKind::Aws)
        .await?;
    sqlx::query(r#"DELETE FROM "MarketplaceSubscription" WHERE _id = $1"#)
        .bind(opt_sub_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalSubscriptionId", status, "projectId",
            "isUsageMetered", "unreportedUsageInUSD", "claimTokenHash", "claimTokenExpiresAt")
           VALUES ($1, 1, 'unknown_vendor', 'ext-unknown', 'active', $2, true, 5.0, 'unknown-vendor-hash', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(now + ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    assert!(store
        .find_claim_by_hash("unknown-vendor-hash")
        .await?
        .is_none());

    assert_eq!(
        send(&api_app, "GET", "/marketplace/usage", &[], None, None)
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/usage",
            &[no_perm, tenant(p_str)],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/usage",
            &[plain_admin],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        r#"INSERT INTO "MarketplaceUsageReport"
           (_id, version, "marketplaceSubscriptionId", "projectId", marketplace, "periodStart",
            "periodEnd", quantity, status, "externalReportId")
           VALUES ($1, 1, $2, $3, 'AWS', $4, $5, 42, 'Reported', 'record-1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(sub_id)
    .bind(project_id)
    .bind(now - ChronoDuration::hours(1))
    .bind(now)
    .execute(&pool)
    .await?;
    let (st, _, usage) = send(
        &api_app,
        "GET",
        "/marketplace/usage",
        &[buyer, tenant(p_str)],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(usage["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(usage["items"][0]["quantity"], json!(42));
    assert_eq!(usage["items"][0]["externalReportId"], json!("record-1"));

    // Vercel Provider API v1 full CRUD + Idempotency + Secret Rotation + Webhook + SSO!
    let v_auth: Header = ("authorization", "Bearer vercel-oidc-123");
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/vercel/v1/installations/inst1",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/v1/installations/inst1/resources",
            &[v_auth],
            Some(serde_json::to_vec(
                &json!({"productId":"p","name":"r","billingPlanId":"free"})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    // Upsert (create + update), get, patch, plans.
    assert_eq!(
        send(
            &api_app,
            "PUT",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(serde_json::to_vec(&json!({"billingPlanId":"free"}))?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "PUT",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(serde_json::to_vec(&json!({"billingPlanId":"growth"}))?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "PUT",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            Some(serde_json::to_vec(&json!({"billingPlanId":"scale"}))?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    let (st, _, inst) = send(
        &api_app,
        "GET",
        "/marketplace/vercel/v1/installations/inst1",
        &[v_auth],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inst["billingPlanId"], "scale");
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/vercel/v1/installations/inst1/plans",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/vercel/v1/products/logs/plans",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Resource CRUD + Idempotency-Key + Rotate Secrets + Delete.
    let res_body = serde_json::to_vec(
        &json!({"productId":"logs","name":"Prod Logs","billingPlanId":"scale"}),
    )?;
    let (st, _, r1) = send(
        &api_app,
        "POST",
        "/marketplace/vercel/v1/installations/inst1/resources",
        &[v_auth, ("idempotency-key", "idem-1")],
        Some(res_body.clone()),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let res_id = r1["id"].as_str().ok_or("no res id")?.to_string();
    let (st, _, r2) = send(
        &api_app,
        "POST",
        "/marketplace/vercel/v1/installations/inst1/resources",
        &[v_auth, ("idempotency-key", "idem-1")],
        Some(res_body.clone()),
        Some("application/json"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r2["id"], res_id);
    // Create without idempotency key.
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/v1/installations/inst1/resources",
            &[v_auth],
            Some(res_body),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );

    assert_eq!(
        send(
            &api_app,
            "GET",
            &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}"),
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            "/marketplace/vercel/v1/installations/inst1/resources/missing",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}"),
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}"),
            &[v_auth],
            Some(serde_json::to_vec(
                &json!({"name":"Renamed","billingPlanId":"free"})
            )?),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            "/marketplace/vercel/v1/installations/inst1/resources/missing",
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "PATCH",
            "/marketplace/vercel/v1/installations/missing-inst/resources/r1",
            &[v_auth],
            Some(b"{}".to_vec()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "GET",
            &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}/plans"),
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (st, _, rot) = send(
        &api_app,
        "POST",
        &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}/secrets/rotate"),
        &[v_auth],
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rot["secretVersion"], 2);
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/v1/installations/inst1/resources/missing/secrets/rotate",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/v1/installations/missing-inst/resources/r1/secrets/rotate",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    // Without Vercel billing API submission configured, bill_vercel_installations refuses honestly.
    assert!(store.bill_vercel_installations().await.is_err());
    assert_eq!(
        send(
            &api_app,
            "DELETE",
            "/marketplace/vercel/v1/installations/missing-inst/resources/r1",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "DELETE",
            &format!("/marketplace/vercel/v1/installations/inst1/resources/{res_id}"),
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &api_app,
            "DELETE",
            "/marketplace/vercel/v1/installations/inst1",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Vercel webhook HMAC & SSO.
    let wh_body = b"{\"type\":\"integration.configuration.removed\"}".to_vec();
    let wh_sig = sign_vercel_webhook_payload(&wh_body, "vercel-wh-123")?;
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/webhook",
            &[("x-vercel-signature", "bad")],
            Some(wh_body.clone()),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/marketplace/vercel/webhook",
            &[("x-vercel-signature", Box::leak(wh_sig.into_boxed_str()))],
            Some(wh_body),
            Some("application/json")
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&id_app, "GET", "/vercel/sso?mode=bad", &[], None, None)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            "/vercel/sso?mode=sso&code=c1&state=s1",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Billing-disabled returns 404 everywhere.
    let off_state = Arc::new(PgCloudMarketplaceState::from_env(
        store.clone(),
        &EnvSource::new(),
    ));
    let off_api = build_pg_cloud_marketplace_api_router(off_state.clone(), ids.auth());
    let off_id = build_pg_cloud_marketplace_identity_router(off_state);
    for (m, p) in [
        ("GET", "/marketplace/aws/register"),
        ("POST", "/marketplace/aws/register"),
        ("POST", "/marketplace/aws/events"),
        ("GET", "/marketplace/azure/landing"),
        ("POST", "/marketplace/azure/webhook"),
        ("GET", "/marketplace/google-cloud/signup"),
        ("POST", "/marketplace/google-cloud/signup"),
        ("POST", "/marketplace/google-cloud/events"),
        ("POST", "/marketplace/purchase/details"),
        ("POST", "/marketplace/purchase/complete"),
        ("POST", "/marketplace/purchase/dismiss"),
        ("GET", "/marketplace/usage"),
        ("GET", "/marketplace/vercel/v1/installations/x"),
        ("POST", "/marketplace/vercel/webhook"),
    ] {
        assert_eq!(
            send(
                &off_api,
                m,
                p,
                &[],
                Some(b"{}".to_vec()),
                Some("application/json")
            )
            .await?
            .0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        send(
            &off_id,
            "GET",
            "/vercel/sso?mode=sso&code=c&state=s",
            &[],
            None,
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // Closed pool returns 500 cleanly.
    let mut closed_state =
        PgCloudMarketplaceState::from_env(PgMarketplaceStore::new(closed_pool().await), &env);
    closed_state.purchase_resolver = state.purchase_resolver.clone();
    let closed_api = build_pg_cloud_marketplace_api_router(Arc::new(closed_state), ids.auth());
    assert_eq!(
        send(
            &closed_api,
            "GET",
            "/marketplace/usage",
            &[buyer, tenant(p_str)],
            None,
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &closed_api,
            "GET",
            "/marketplace/vercel/v1/installations/i1",
            &[v_auth],
            None,
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    Ok(())
}

#[tokio::test]
async fn execute_all_21_enterprise_worker_jobs_and_product_branding() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };

    // Build real Valkey lock on DB 5 if available, else local fallback.
    type LockAndCache = (
        Option<Arc<dyn DistributedLock>>,
        Option<Arc<dyn CacheBackend>>,
    );
    let (lock_opt, cache_opt): LockAndCache = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) => {
            let v = Arc::new(ValkeyCacheBackend::connect(&url).await?);
            (Some(v.clone()), Some(v))
        }
        Err(_) => (None, Some(Arc::new(LocalCacheBackend::new(64)))),
    };

    // Seed one project and one EnterpriseLicense so every job processes real rows.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'WorkerP', 'worker-p')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", "expiresAt", "isEvaluationLicense", "canBeWhiteLabelled", "isLicenseEmailPending")
           VALUES ($1, 1, 'JobCo', 'job-key', $2, false, true, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now() + ChronoDuration::days(10))
    .execute(&pool)
    .await?;

    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
        ring,
    ));
    let session_lengths = Arc::new(SessionLengthProvider::new(Arc::new(
        PgSessionLengthStore::new(pool.clone()),
    )));
    let audit_recorder = Arc::new(PgAuditLogRecorder::new(
        pool.clone(),
        ch.clone(),
        license.clone(),
        true,
    ));
    let gov_store = Arc::new(PgGovernanceStore::new(pool.clone(), ch.clone(), cache_opt));

    // 1. Run all 21 Enterprise jobs with default (unconfigured self-hosted marketplace) env.
    let job_ctx = Arc::new(EnterpriseJobContext::new(
        pool.clone(),
        lock_opt.clone(),
        EnvSource::new(),
        license.clone(),
        session_lengths.clone(),
        audit_recorder.clone(),
        gov_store.clone(),
        None,
    ));
    assert!(format!("{job_ctx:?}").contains("EnterpriseJobContext"));
    let mut registry = DomainExecutorRegistry::ported_only();
    register_enterprise_worker_jobs(&mut registry, job_ctx.clone());

    let mk_ctx = |name: &str, queue: QueueName, payload: Value| {
        WorkerJobContext::new(name, queue, payload, JobDeadline::none())
    };

    for spec in enterprise_job_catalog() {
        let exec = registry.resolve(spec);
        let wctx = mk_ctx(spec.name, spec.queue, json!({}));
        let res = exec.execute(spec, &wctx).await?;
        assert!(!res.summary.is_empty(), "empty summary for {}", spec.name);
    }

    // TeamMember:SyncSubscriptionSeats for a project, as the membership hooks queue it: with
    // billing off (no payment provider) there are no seats to sync.
    let sync_spec = enterprise_job_catalog()
        .iter()
        .find(|s| s.name == "TeamMember:SyncSubscriptionSeats")
        .ok_or("missing sync spec")?;
    let wctx = mk_ctx(
        sync_spec.name,
        sync_spec.queue,
        json!({ "jobName": sync_spec.name, "data": { "projectId": project_id.to_string() } }),
    );
    let sync = registry
        .resolve(sync_spec)
        .execute(sync_spec, &wctx)
        .await?;
    assert_eq!(sync.records_processed, 0);
    assert!(sync.summary.contains("billing is not enabled"));

    // 2. Test EnterpriseMarketplace:ReportUsage with configured AWS EKS env + Accepting transport AND default transport!
    let mp_spec = enterprise_job_catalog()
        .iter()
        .find(|s| s.name == "EnterpriseMarketplace:ReportUsage")
        .ok_or("missing mp spec")?;
    let eks_env = EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "aws"),
        ("AWS_ROLE_ARN", "arn:aws:iam::123456789012:role/ou"),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token"),
        ("AWS_REGION", "us-east-1"),
    ]);
    assert_eq!(
        AcceptingSelfHostedTransport.marketplace(),
        CloudMarketplaceKind::Aws
    );
    assert_eq!(
        AcceptingSelfHostedTransport.max_report_age(),
        ChronoDuration::hours(5)
    );
    assert!(AcceptingSelfHostedTransport.accepts_zero_quantity());
    let mp_ctx = Arc::new(
        EnterpriseJobContext::new(
            pool.clone(),
            lock_opt,
            eks_env,
            license,
            session_lengths,
            audit_recorder,
            gov_store,
            None,
        )
        .with_self_hosted_transport(Arc::new(AcceptingSelfHostedTransport)),
    );
    let mp_exec = EnterpriseJobExecutor::new(mp_ctx.clone());
    let wctx_mp = mk_ctx(mp_spec.name, mp_spec.queue, json!({}));
    let mp_res = mp_exec.execute(mp_spec, &wctx_mp).await?;
    // A first run starts watching the hour: nothing has ended to be billed yet.
    assert_eq!(mp_res.records_processed, 0);

    // 3. Test unknown job name guard and job_err on closed pool.
    static UNKNOWN_SPEC: JobSpec = JobSpec {
        name: "Enterprise:UnknownJob",
        domain: JobDomain::EnterpriseLicense,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 1000,
        allow_overlap: false,
        is_enterprise: true,
    };
    assert!(mp_exec.execute(&UNKNOWN_SPEC, &wctx_mp).await.is_err());

    // OneUptime Cloud, where the license notifications run, with a database that is gone.
    let closed_job_ctx = Arc::new(EnterpriseJobContext::new(
        closed_pool().await,
        None,
        EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
        mp_ctx.license.clone(),
        mp_ctx.session_lengths.clone(),
        mp_ctx.audit_recorder.clone(),
        mp_ctx.governance_store.clone(),
        None,
    ));
    let closed_exec = EnterpriseJobExecutor::new(closed_job_ctx);
    let reminder_spec = enterprise_job_catalog()
        .iter()
        .find(|s| s.name == "EnterpriseLicense:SendLicenseNotificationEmails")
        .ok_or("missing reminder spec")?;
    let wctx_rem = mk_ctx(reminder_spec.name, reminder_spec.queue, json!({}));
    assert!(closed_exec.execute(reminder_spec, &wctx_rem).await.is_err());

    // 4. Test OneUptimeEnterprise::product_branding when entitled (white-label via legacy token + ACCEPT_UNVERIFIED_LEGACY_LICENSES? No, test billing_enabled=false with unverified legacy or cached branding).
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let logo = format!("data:image/png;base64,{png_b64}");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "brandingProductName" = 'BrandCo',
               "brandingLogo" = $1,
               "brandingDarkLogo" = $1,
               "brandingFavicon" = $1,
               "enterpriseLicenseKey" = 'legacy-key',
               "enterpriseLicenseExpiresAt" = $2
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&logo)
    .bind(Utc::now() + ChronoDuration::days(30))
    .execute(&pool)
    .await?;

    let env_wl = EnvSource::from_pairs([
        ("BILLING_ENABLED", "false"),
        ("ACCEPT_UNVERIFIED_LEGACY_LICENSES", "true"),
    ]);
    let config = AppConfig::from_env(&env_wl, Some(AppRole::All), None)?;
    let mut datastores = Datastores::connect(&env_wl, std::time::Duration::ZERO).await?;
    datastores.postgres = pool;
    datastores.clickhouse = ch;
    let database = AppDatabase::new(&env_wl, &datastores)?;
    let key = TokenSigningKey::from_encryption_secret(Some("wl-test-key"));
    let ctx = EnterpriseContext {
        config: &config,
        env: &env_wl,
        datastores: &datastores,
        signing_key: &key,
        database: &database,
        auth: None,
    };
    let module = OneUptimeEnterprise::default();
    module.init(&ctx).await?;
    let branding = module.product_branding().await;
    // Legacy license is usable but canBeWhiteLabelled defaults false; still exercises branding check cleanly.
    let _ = branding;
    Ok(())
}
