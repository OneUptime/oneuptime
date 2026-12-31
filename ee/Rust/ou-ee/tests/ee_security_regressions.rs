//! Regression tests for Enterprise billing, reseller, SCIM, and offline-license invariants.

#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/scim.rs"]
mod scim_support;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use aws_lc_rs::signature::Ed25519KeyPair;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_auth::crypto_tokens::{JsonWebToken, ResellerClaims, TokenSigningKey};
use ou_auth::request_origin::RequestOriginReader;
use ou_billing::BillingProvider;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, READ_ONLY_CREDENTIAL_MESSAGE,
};
use ou_domain_core::hooks::ProjectHooks;
use ou_ee::billing::StripeBillingProvider;
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
};
use ou_ee::license::{
    sha256_hex, InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider,
    LicenseServerRateLimiter, TrustedLicenseKeyRing, MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
};
use ou_ee::pg_billing::{build_pg_billing_router, PgBillingApiState, PgBillingStore};
use ou_ee::pg_license::{
    build_pg_license_server_router, parse_ed25519_signing_key_pem, PgLicenseApiState,
    PgLicenseStore, ACTIVITY_OFFLINE_TOKEN_ISSUED,
};
use ou_ee::pg_scim::{
    build_pg_scim_identity_router, build_pg_scim_identity_router_with_oauth_limit, PgScimApiState,
    PgScimStore,
};
use ou_ee::scim::{ScimConnectionConfig, SCIM_OAUTH_TOKEN_MAX_BODY_BYTES};
use ou_security::{CaptchaVerifier, ClientIpResolver};
use scim_support::{service as scim_service, Refreshed};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use stripe::{refusal, reply, MockStripe};
use tokio::task::JoinSet;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(json_body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_body.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, parsed))
}

fn licensed(is_hosted: bool) -> Arc<LicenseProvider> {
    let inputs = LicenseInputs {
        enterprise_edition_first_seen_at: Some(Utc::now()),
        is_billing_enabled: is_hosted,
        ..LicenseInputs::default()
    };
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(inputs));
    Arc::new(LicenseProvider::new(loader, TrustedLicenseKeyRing::empty()))
}

fn make_ed25519_keypair() -> TestResult<Ed25519KeyPair> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 gen failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64_STD.encode(pkcs8.as_ref())
    );
    parse_ed25519_signing_key_pem(&pem).ok_or_else(|| "failed to parse generated PEM".into())
}

#[tokio::test]
async fn read_only_credential_cannot_mutate_billing_payment_methods_or_pay_invoices() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId")
           VALUES ($1, 1, 'ReadOnlyBilling', $2, 'cus_ro_1')"#,
    )
    .bind(project_id)
    .bind(project_id.to_string())
    .execute(&pool)
    .await?;

    let mock_stripe = MockStripe::default();
    let stripe_base = mock_stripe.serve().await?;
    let stripe_provider: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_ro", Some(stripe_base))?);

    let ids = Identities::new();
    let p_str = ids.known_project(&project_id.to_string());
    let ro_key = Uuid::new_v4();
    let owners = json!({ "permissions": [{ "permission": "ProjectOwner" }] });
    ids.resolver().add_project_api_key(
        ro_key,
        p_str,
        Uuid::new_v4().to_string(),
        "ReadOnlyOwnerKey",
        serde_json::from_value(owners)?,
        true,
    );
    let ro_header: Header = ("apikey", Box::leak(ro_key.to_string().into_boxed_str()));

    let state = Arc::new(PgBillingApiState::new(
        true,
        "whsec_ro",
        Some(stripe_provider),
        Arc::new(PgBillingStore::new(pool)),
    ));
    let app = build_pg_billing_router(state, ids.auth());

    for (path, body) in [
        ("/billing-payment-methods/setup", None),
        (
            "/billing-payment-methods/set-default",
            Some(json!({ "data": { "paymentProviderPaymentMethodId": "pm_ro_1" } })),
        ),
        (
            "/billing-invoices/pay",
            Some(json!({ "data": { "paymentProviderInvoiceId": "in_ro_1" } })),
        ),
    ] {
        let (status, val) =
            send_json(&app, "POST", path, &[ro_header, tenant(p_str)], body).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "route {path}");
        assert_eq!(
            val["error"].as_str(),
            Some(READ_ONLY_CREDENTIAL_MESSAGE),
            "route {path}: {val}"
        );
    }
    assert!(
        mock_stripe.calls().is_empty(),
        "read-only credential must never reach Stripe: {:?}",
        mock_stripe.routes()
    );
    Ok(())
}

#[tokio::test]
async fn reseller_activate_rejects_duplicates_and_refund_revokes_coupons_and_all_projects(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let reseller_obj_id = Uuid::new_v4();
    let reseller_plan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller"
           (_id, version, "resellerId", name, description, username, password)
           VALUES ($1, 1, 'appsumo-sec', 'AppSumo Sec', 'desc', 'u', 'p')"#,
    )
    .bind(reseller_obj_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResellerPlan"
           (_id, version, "resellerId", "planId", name, "planType", description, "monitorLimit", "teamMemberLimit")
           VALUES ($1, 1, $2, 'plan-sec', 'Tier 1', 'Growth', 'desc', 10, 5)"#,
    )
    .bind(reseller_plan_id)
    .bind(reseller_obj_id)
    .execute(&pool)
    .await?;

    let mock_stripe = MockStripe::default();
    mock_stripe.on(
        "POST /coupons",
        vec![
            reply(200, json!({ "id": "cpn_sec_1" })),
            reply(200, json!({ "id": "cpn_sec_2" })),
        ],
    );
    mock_stripe.on(
        "DELETE /coupons/cpn_sec_1",
        vec![reply(200, json!({ "id": "cpn_sec_1", "deleted": true }))],
    );
    mock_stripe.on(
        "DELETE /coupons/cpn_sec_2",
        vec![refusal(500, "api_error", None, "Stripe down"); 5],
    );
    let stripe_base = mock_stripe.serve().await?;
    let stripe_raw = Arc::new(
        StripeBillingProvider::new("sk_test_reseller_sec", Some(stripe_base))?
            .with_retry_scale_ms(1),
    );
    let stripe_provider: Arc<dyn BillingProvider> = stripe_raw.clone();

    let runtime = Arc::new(BillingHookRuntimeCell::default());
    runtime.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::clone(&stripe_provider)),
        ..BillingHookRuntime::default()
    });
    let mut hooks = PgHookRegistry::default();
    hooks.register(
        "Project",
        Arc::new(ProjectHooks::with_billing(
            true,
            Some(Arc::clone(&stripe_provider)),
            None,
        )),
    )?;
    register_billing_model_hooks(&mut hooks, Arc::clone(&runtime))?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let signing_key = TokenSigningKey::from_encryption_secret(Some("reseller-sec-secret"));
    let reseller_pwv = ou_crypto::credential_version_tag(
        signing_key.active_key(),
        "reseller-password-v1",
        "appsumo-sec",
        "p",
    );
    let bearer = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "appsumo-sec".to_string(),
            pwv: Some(reseller_pwv),
        },
        3600,
        None,
    )?;
    let stale_bearer = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "appsumo-sec".to_string(),
            pwv: Some("00000000000000000000000000000000".to_string()),
        },
        3600,
        None,
    )?;
    let stale_auth_header = format!("Bearer {stale_bearer}");
    let auth_header = format!("Bearer {bearer}");
    let ids = Identities::new();
    let state = Arc::new(
        PgBillingApiState::new(
            true,
            "whsec",
            Some(Arc::clone(&stripe_provider)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_pg_service(pg_service)
        .with_stripe_client(Some(stripe_raw))
        .with_token_signing_key(signing_key)
        .with_dashboard_url("https://app.oneuptime.test"),
    );
    let router = build_pg_billing_router(state, ids.auth());

    // 0. Reseller token with stale/rotated pwv must be rejected with 401.
    let (stale_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", stale_auth_header.as_str())],
        Some(json!({
            "action": "activate",
            "plan_id": "plan-sec",
            "uuid": "LIC-STALE-1",
            "activation_email": "buyer@example.com",
        })),
    )
    .await?;
    assert_eq!(stale_st, StatusCode::UNAUTHORIZED);

    // 1. Activate creates PromoCode; duplicate activate for same license is refused with 400.
    let activate_body = json!({
        "action": "activate",
        "plan_id": "plan-sec",
        "uuid": "LIC-DUP-1",
        "activation_email": "buyer@example.com",
    });
    let (st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(activate_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);

    let (dup_st, dup_val) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(activate_body.clone()),
    )
    .await?;
    assert_eq!(dup_st, StatusCode::BAD_REQUEST);
    assert!(dup_val["error"]
        .as_str()
        .is_some_and(|m| m.contains("already been activated")));

    // 2. Refund before project creation marks PromoCode used+deleted and deletes Stripe coupon.
    let refund_body = json!({
        "action": "refund",
        "plan_id": "plan-sec",
        "uuid": "LIC-DUP-1",
    });
    let (ref_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(refund_body.clone()),
    )
    .await?;
    assert_eq!(ref_st, StatusCode::OK);
    let (used, deleted_at): (bool, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "isPromoCodeUsed", "deletedAt" FROM "PromoCode" WHERE "promoCodeId" = 'cpn_sec_1'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(used);
    assert!(deleted_at.is_some());
    assert!(
        mock_stripe
            .routes()
            .iter()
            .any(|r| r == "DELETE /coupons/cpn_sec_1"),
        "expected DELETE /coupons/cpn_sec_1, got {:?}",
        mock_stripe.routes()
    );

    // 3. Re-activate after soft-delete succeeds; refund still returns 200 even if Stripe coupon delete fails.
    let (re_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(activate_body),
    )
    .await?;
    assert_eq!(re_st, StatusCode::CREATED);
    let (ref2_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(refund_body),
    )
    .await?;
    assert_eq!(ref2_st, StatusCode::OK);
    assert!(mock_stripe
        .routes()
        .iter()
        .any(|r| r == "DELETE /coupons/cpn_sec_2"));

    // 4. Two active projects under one (resellerId, resellerLicenseId): activate is rejected and refund deletes BOTH.
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    for (pid, name) in [(p1, "MultiProj1"), (p2, "MultiProj2")] {
        sqlx::query(
            r#"INSERT INTO "Project"
               (_id, version, name, slug, "resellerId", "resellerPlanId", "resellerLicenseId")
               VALUES ($1, 1, $2, $3, $4, $5, 'LIC-MULTI-1')"#,
        )
        .bind(pid)
        .bind(name)
        .bind(pid.to_string())
        .bind(reseller_obj_id)
        .bind(reseller_plan_id)
        .execute(&pool)
        .await?;
    }
    let (dup_proj_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(json!({
            "action": "activate",
            "plan_id": "plan-sec",
            "uuid": "LIC-MULTI-1",
            "activation_email": "buyer@example.com",
        })),
    )
    .await?;
    assert_eq!(dup_proj_st, StatusCode::BAD_REQUEST);

    let (ref_multi_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(json!({
            "action": "refund",
            "plan_id": "plan-sec",
            "uuid": "LIC-MULTI-1",
        })),
    )
    .await?;
    assert_eq!(ref_multi_st, StatusCode::OK);
    let remaining_active: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Project"
           WHERE "resellerLicenseId" = 'LIC-MULTI-1' AND "deletedAt" IS NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        remaining_active, 0,
        "refund must delete all matching projects"
    );

    // 5. Rotating the reseller password immediately returns 401 BEFORE looking up plan_id
    //    (preventing plan-existence or ownership enumeration with a revoked token).
    sqlx::query(r#"UPDATE "Reseller" SET "password" = 'rotated-secret' WHERE _id = $1"#)
        .bind(reseller_obj_id)
        .execute(&pool)
        .await?;
    let (revoked_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(json!({
            "action": "refund",
            "plan_id": "nonexistent-plan-probe",
            "uuid": "LIC-MULTI-1",
        })),
    )
    .await?;
    assert_eq!(revoked_st, StatusCode::UNAUTHORIZED);

    // 6. Soft-deleting the reseller also returns 401 BEFORE looking up plan_id.
    sqlx::query(r#"UPDATE "Reseller" SET "deletedAt" = now() WHERE _id = $1"#)
        .bind(reseller_obj_id)
        .execute(&pool)
        .await?;
    let (deleted_st, _) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo-sec",
        &[("authorization", auth_header.as_str())],
        Some(json!({
            "action": "refund",
            "plan_id": "nonexistent-plan-probe",
            "uuid": "LIC-MULTI-1",
        })),
    )
    .await?;
    assert_eq!(deleted_st, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn scim_deactivation_removes_unassigned_membership_with_and_without_push_groups() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let bearer = "scim-deprovision-unassigned-secret";
    let auth_header = format!("Bearer {bearer}");

    for (enable_push_groups, is_hosted, plan) in [
        (false, false, "Scale"),
        (true, false, "Scale"),
        (true, true, "Free"),
    ] {
        let project_id = Uuid::new_v4();
        let scim_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
               VALUES ($1, 1, 'ScimUnassignedOrg', $2, $3)"#,
        )
        .bind(project_id)
        .bind(project_id.to_string())
        .bind(plan)
        .execute(&pool)
        .await?;
        let unassigned_team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team"
               (_id, version, "projectId", name, slug, "isTeamEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember")
               VALUES ($1, 1, $2, 'Unassigned', $3, false, false, false)"#,
        )
        .bind(unassigned_team)
        .bind(project_id)
        .bind(unassigned_team.to_string())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSCIM"
               (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
               VALUES ($1, 1, $2, 'Okta', $3, true, true, $4)"#,
        )
        .bind(scim_id)
        .bind(project_id)
        .bind(ScimConnectionConfig::hash_secret(bearer))
        .bind(enable_push_groups)
        .execute(&pool)
        .await?;

        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, name, email, slug)
               VALUES ($1, 1, 'Ada', $2, $3)"#,
        )
        .bind(user_id)
        .bind(format!("ada-{user_id}@acme.test"))
        .bind(user_id.to_string())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember"
               (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(unassigned_team)
        .bind(user_id)
        .execute(&pool)
        .await?;

        let refreshed = Arc::new(Refreshed::default());
        let svc = scim_service(&pool, is_hosted, refreshed)?;
        let state = Arc::new(PgScimApiState {
            license: licensed(true),
            token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-deprov-test")),
            public_url: "https://oneuptime.test".to_string(),
            store: Arc::new(PgScimStore::new(pool.clone(), svc, is_hosted)),
        });
        let app = build_pg_scim_identity_router(state);

        let (st, body) = send_json(
            &app,
            "PATCH",
            &format!("/scim/v2/{scim_id}/Users/{user_id}"),
            &[("authorization", auth_header.as_str())],
            Some(json!({
                "Operations": [{ "op": "replace", "path": "active", "value": false }]
            })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "push={enable_push_groups} hosted={is_hosted} plan={plan}: {body}"
        );
        let active_memberships: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            active_memberships, 0,
            "deactivating SCIM user must remove Unassigned team membership (push={enable_push_groups}, hosted={is_hosted}, plan={plan})"
        );
    }
    Ok(())
}

#[tokio::test]
async fn scim_oauth_token_caps_body_params_and_rate_and_v2_authenticates_before_body_read(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let refreshed = Arc::new(Refreshed::default());
    let svc = scim_service(&pool, true, refreshed)?;
    let state = Arc::new(PgScimApiState {
        license: licensed(true),
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-oauth-cap-test")),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(PgScimStore::new(pool, svc, true)),
    });
    let app =
        build_pg_scim_identity_router_with_oauth_limit(state, 2, 60, ClientIpResolver::new(1));

    // 1. Oversized /scim/oauth/token body (> 16 KiB) rejected with 413 Payload Too Large.
    let big_req = Request::builder()
        .method(Method::POST)
        .uri("/scim/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-forwarded-for", "198.51.100.1")
        .body(Body::from(vec![b'a'; SCIM_OAUTH_TOKEN_MAX_BODY_BYTES + 1]))?;
    let big_resp = app.clone().oneshot(big_req).await?;
    assert_eq!(big_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. Excessive parameter count (> 32) rejected with 400 invalid_request.
    let too_many_params = (0..35)
        .map(|i| format!("k{i}=v{i}"))
        .collect::<Vec<_>>()
        .join("&");
    let params_req = Request::builder()
        .method(Method::POST)
        .uri("/scim/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-forwarded-for", "198.51.100.2")
        .body(Body::from(too_many_params))?;
    let params_resp = app.clone().oneshot(params_req).await?;
    assert_eq!(params_resp.status(), StatusCode::BAD_REQUEST);
    let params_bytes = params_resp.into_body().collect().await?.to_bytes();
    let params_json: Value = serde_json::from_slice(&params_bytes)?;
    assert_eq!(params_json["error"], "invalid_request");

    // 3. Per-IP rate limit triggers 429 + Retry-After on 3rd request from same client IP.
    for attempt in 1..=3 {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/scim/oauth/token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-forwarded-for", "198.51.100.3")
            .body(Body::from("grant_type=client_credentials"))?;
        let resp = app.clone().oneshot(req).await?;
        if attempt <= 2 {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(resp.headers().contains_key(header::RETRY_AFTER));
        }
    }

    // 4. Unauthenticated SCIM v2 request must reject with 401 BEFORE reading/buffering the body.
    let polled = Arc::new(AtomicBool::new(false));
    let polled_flag = Arc::clone(&polled);
    let trap_stream = futures::stream::poll_fn(move |_cx| {
        polled_flag.store(true, Ordering::SeqCst);
        Poll::Ready(Some(Err::<bytes::Bytes, std::io::Error>(
            std::io::Error::other("body must not be polled before authentication"),
        )))
    });
    let unauth_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/scim/v2/{}/Users", Uuid::new_v4()))
        .header(header::CONTENT_TYPE, "application/scim+json")
        .body(Body::from_stream(trap_stream))?;
    let unauth_resp = app.clone().oneshot(unauth_req).await?;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);
    assert!(
        !polled.load(Ordering::SeqCst),
        "unauthenticated SCIM request must not buffer or poll body"
    );
    Ok(())
}

#[tokio::test]
async fn offline_license_token_concurrent_requests_enforce_ten_installation_cap() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let lic_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", "expiresAt", "userLimit",
            "isEvaluationLicense", "canBeWhiteLabelled", email)
           VALUES ($1, 1, 'RaceCo', 'race-lic-key', $2, 25, false, false, 'buyer@race.test')"#,
    )
    .bind(lic_id)
    .bind(now + ChronoDuration::days(90))
    .execute(&pool)
    .await?;

    let portal_token = "concurrent-offline-portal-token";
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseAccessLink"
           (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt")
           VALUES ($1, 1, $2, 'buyer@race.test', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(lic_id)
    .bind(sha256_hex(portal_token))
    .bind(now + ChronoDuration::days(5))
    .execute(&pool)
    .await?;

    let env = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    let provider = licensed(true);
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let limiter = Arc::new(LicenseServerRateLimiter::from_env(cache, &env));
    let store = Arc::new(PgLicenseStore::from_env(pool.clone(), &env));
    let ids = Identities::new();

    // 1. Missing signing key returns 400 Unavailable without inserting an activity row.
    let no_key_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: Arc::clone(&store),
            provider: Arc::clone(&provider),
            signing_key: None,
            rate_limiter: Arc::clone(&limiter),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let (unavail_st, _) = send_json(
        &no_key_app,
        "POST",
        "/enterprise-license-page/offline-token",
        &[],
        Some(json!({
            "token": portal_token,
            "instanceId": Uuid::new_v4().to_string(),
        })),
    )
    .await?;
    assert_eq!(unavail_st, StatusCode::BAD_REQUEST);

    // 2. 15 concurrent requests for distinct installations must mint at most 10 tokens.
    let kp = make_ed25519_keypair()?;
    let server_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store,
            provider,
            signing_key: Some(Arc::new(kp)),
            rate_limiter: limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    let mut set = JoinSet::new();
    for _ in 0..15 {
        let app = server_app.clone();
        let inst = Uuid::new_v4().to_string();
        set.spawn(async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license-page/offline-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "token": portal_token, "instanceId": inst }).to_string(),
                ));
            match req {
                Ok(req) => app.oneshot(req).await.map(|r| r.status()).ok(),
                Err(_) => None,
            }
        });
    }
    let mut ok_count = 0usize;
    let mut bad_count = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Some(StatusCode::OK) => ok_count += 1,
            Some(StatusCode::BAD_REQUEST) => bad_count += 1,
            other => return Err(format!("unexpected status: {other:?}").into()),
        }
    }
    assert_eq!(ok_count, MAX_SELF_SERVED_OFFLINE_INSTALLATIONS);
    assert_eq!(bad_count, 15 - MAX_SELF_SERVED_OFFLINE_INSTALLATIONS);

    let distinct_issued: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT "instanceId")::bigint
           FROM "EnterpriseLicenseActivity"
           WHERE "enterpriseLicenseId" = $1
             AND "activityType" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(lic_id)
    .bind(ACTIVITY_OFFLINE_TOKEN_ISSUED)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        distinct_issued as usize,
        MAX_SELF_SERVED_OFFLINE_INSTALLATIONS
    );
    Ok(())
}
