//! Live PostgreSQL + Valkey integration tests for custom domain certificates
//! (#14163: label-scoped RBAC, `AcmeCertificate.expiresAt`, Valkey
//! `CertificateOrderFailures`) and on-demand certificate order throttling
//! (#13944) directly over `PgCoreStore` + `ValkeyCacheBackend` + `build_router`.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::custom_domains::{
    record_certificate_order_failure, ON_DEMAND_ORDER_BUDGET, ON_DEMAND_ORDER_KEY_PREFIX,
    ORDER_BUDGET_KEY_PREFIX, ORDER_BUDGET_LIMIT_REACHED_MESSAGE, ORDER_FAILURE_KEY_PREFIX,
};
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, DomainError, PgCoreStore, SslOrderer,
};
use ou_security::ManualClock;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "custom-domains-pg-valkey-jwt-secret";
const ENCRYPTION_SECRET: &str = "custom-domains-pg-valkey-enc-secret";
const START_MS: u64 = 1_767_225_600_000;

#[derive(Debug)]
struct FailingSslOrderer(&'static str);

#[async_trait]
impl SslOrderer for FailingSslOrderer {
    async fn order_certificate(
        &self,
        _domain_id: &str,
        _full_domain: &str,
        _on_demand: bool,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(self.0.to_string()))
    }

    async fn reissue_certificate(
        &self,
        _domain_id: &str,
        _full_domain: &str,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(self.0.to_string()))
    }
}

async fn get_json(
    app: &Router,
    uri: &str,
    bearer: &str,
    project_id: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"))
        .header(HEADER_PROJECT_ID, project_id)
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

#[tokio::test]
async fn certificates_route_merges_acme_expiry_valkey_failures_and_enforces_label_rbac_on_postgres_and_valkey(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let label_member_id = Uuid::new_v4();
    let incident_only_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let sp_id = Uuid::new_v4();
    let apex_id = Uuid::new_v4();
    let sp_domain_id = Uuid::new_v4();
    let sp_domain_2_id = Uuid::new_v4();
    let unique_suffix = project_id.simple().to_string();
    let host1 = format!("cert-ok-{unique_suffix}.acme.test");
    let host2 = format!("cert-fail-{unique_suffix}.acme.test");

    for (uid, email) in [
        (owner_id, "owner-cd@example.com"),
        (label_member_id, "label-cd@example.com"),
        (incident_only_id, "inc-cd@example.com"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
               "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
               VALUES ($1, $2, 'User', $3, 'hash', true, false, false, false, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(format!("u-{uid}"))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'CD Proj', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("proj-{unique_suffix}"))
    .execute(&pool)
    .await?;

    for (lid, name) in [(label_a, "Prod"), (label_b, "Staging")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "isArchived", "version")
               VALUES ($1, $2, $3, $4, '#2ecc71', false, 1)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{lid}"))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Main Status', $3, 1)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .bind(format!("sp-{unique_suffix}"))
    .execute(&pool)
    .await?;

    // Attach LABEL_B initially; LABEL_MEMBER only has LABEL_A.
    sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
        .bind(sp_id)
        .bind(label_b)
        .execute(&pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "isVerified", "slug", "version")
           VALUES ($1, $2, 'acme.test', 'tok-123', true, $3, 1)"#,
    )
    .bind(apex_id)
    .bind(project_id)
    .bind(format!("dom-{unique_suffix}"))
    .execute(&pool)
    .await?;

    for (did, sub, full) in [
        (
            sp_domain_id,
            format!("cert-ok-{unique_suffix}"),
            host1.as_str(),
        ),
        (
            sp_domain_2_id,
            format!("cert-fail-{unique_suffix}"),
            host2.as_str(),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId",
               "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
               "isSslProvisioned", "isCustomCertificate", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, true, false, false, 1)"#,
        )
        .bind(did)
        .bind(project_id)
        .bind(apex_id)
        .bind(sp_id)
        .bind(sub)
        .bind(full)
        .bind(format!("cname-{did}"))
        .execute(&pool)
        .await?;
    }

    // Seed AcmeCertificate row with expiresAt for host1.
    let expires_at = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("bad date")?;
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate" ("domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
           VALUES ($1, 'CERT-PEM', 'KEY-PEM', now(), $2, 1)"#,
    )
    .bind(&host1)
    .bind(expires_at)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let pid_str = project_id.to_string();
    resolver.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for uid in [owner_id, label_member_id, incident_only_id] {
        resolver.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![pid_str.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
    }
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        &pid_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        label_member_id.to_string(),
        &pid_str,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectStatusPage")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([label_a.to_string()]),
                UserPermission::allow("ReadStatusPageDomain")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([label_a.to_string()]),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        incident_only_id.to_string(),
        &pid_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let owner_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some(4_102_444_800),
    })?;
    let label_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: label_member_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some(4_102_444_800),
    })?;
    let incident_only_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: incident_only_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some(4_102_444_800),
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let clock = Arc::new(ManualClock::new(START_MS));
    let mut state = CoreDomainState::with_in_memory_providers(config, resolver, store);
    state.set_clock(Arc::clone(&clock) as Arc<dyn ou_security::Clock>);
    state.cache = Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>);
    state.atomic_cache = Some(Arc::clone(&valkey) as Arc<dyn AtomicCacheBackend>);
    state.ssl_orderer = Arc::new(FailingSslOrderer(
        "CAA record forbids issuance for this domain.",
    ));
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));

    // Record a failed certificate order for host2 in live Valkey.
    record_certificate_order_failure(
        &state,
        &host2,
        "CAA record forbids issuance for this domain.",
    )
    .await;

    let cert_uri = format!("/api/status-page-domain/certificates/{sp_id}");

    // 1. Owner sees both domains with AcmeCertificate.expiresAt on host1 and Valkey failure on host2!
    let (st, body) = get_json(&app, &cert_uri, &owner_tok, &pid_str).await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    let domains = body["domains"].as_array().ok_or("missing domains array")?;
    assert_eq!(domains.len(), 2);
    let row1 = domains
        .iter()
        .find(|d| d["domainId"] == sp_domain_id.to_string())
        .ok_or("missing host1 row")?;
    assert_eq!(row1["expiresAt"], json!("2026-06-15T12:00:00.000Z"));
    assert!(row1.get("lastOrderError").is_none());
    let row2 = domains
        .iter()
        .find(|d| d["domainId"] == sp_domain_2_id.to_string())
        .ok_or("missing host2 row")?;
    assert!(row2.get("expiresAt").is_none());
    assert_eq!(
        row2["lastOrderError"],
        json!("CAA record forbids issuance for this domain.")
    );
    assert_eq!(row2["lastOrderFailedAt"], json!("2026-01-01T00:00:00.000Z"));

    // 2. Label-scoped member (LABEL_A only) sees empty list while StatusPage carries only LABEL_B.
    let (st, body) = get_json(&app, &cert_uri, &label_tok, &pid_str).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, json!({ "domains": [] }));

    // 3. Member without StatusPageDomain read permission gets 422.
    let (st, _) = get_json(&app, &cert_uri, &incident_only_tok, &pid_str).await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Attaching LABEL_A to StatusPage opens both domain certificate rows to LABEL_MEMBER!
    sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
        .bind(sp_id)
        .bind(label_a)
        .execute(&pool)
        .await?;
    let (st, body) = get_json(&app, &cert_uri, &label_tok, &pid_str).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["domains"].as_array().map(Vec::len), Some(2));

    // 5. check-dns on host1 (which already has unexpired AcmeCertificate) returns Issued without ordering!
    let (st, body) = get_json(
        &app,
        &format!("/api/status-page-domain/check-dns/{sp_domain_id}"),
        &owner_tok,
        &pid_str,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isVerified"], json!(true));
    assert_eq!(
        body["certificate"],
        json!({ "certificateStatus": "Issued" })
    );

    // 6. check-dns on host2 (failing SslOrderer) returns 200 with certificateStatus: Failed & records Valkey failure!
    let (st, body) = get_json(
        &app,
        &format!("/api/status-page-domain/check-dns/{sp_domain_2_id}"),
        &owner_tok,
        &pid_str,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isVerified"], json!(true));
    assert_eq!(
        body["certificate"],
        json!({
            "certificateStatus": "Failed",
            "certificateError": "CAA record forbids issuance for this domain.",
        })
    );

    // 7. Immediate order-ssl on host2 hits live Valkey per-domain 15m window (429 with prior error)!
    let (st, body) = get_json(
        &app,
        &format!("/api/status-page-domain/order-ssl/{sp_domain_2_id}"),
        &owner_tok,
        &pid_str,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("CAA record forbids issuance"),
        "expected failure message in 429, got {body}"
    );

    // Clean up all Valkey keys touched by this test!
    let window_idx = START_MS / (15 * 60 * 1000);
    for key in [
        format!("{ORDER_FAILURE_KEY_PREFIX}{host1}"),
        format!("{ORDER_FAILURE_KEY_PREFIX}{host2}"),
        format!("{ON_DEMAND_ORDER_KEY_PREFIX}{host1}"),
        format!("{ON_DEMAND_ORDER_KEY_PREFIX}{host2}"),
        format!("{ORDER_BUDGET_KEY_PREFIX}{ON_DEMAND_ORDER_BUDGET}-{pid_str}-{window_idx}"),
        format!("LetsEncryptAccountOrderBudget-window-{window_idx}"),
    ] {
        let _ = valkey.delete(&key).await;
    }
    let _ = ORDER_BUDGET_LIMIT_REACHED_MESSAGE;

    Ok(())
}
