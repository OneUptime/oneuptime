//! Comprehensive PostgreSQL & HTTP tests for `pg_scim` (`ProjectSCIM`,
//! `StatusPageSCIM`, `ProjectSCIMUser`, `User`, `Team`, `TeamMember`,
//! `StatusPagePrivateUser`, `StatusPagePrivateUserSession`, Bulk, Schemas,
//! ResourceTypes, OAuth 2.0 Client Credentials dual-secret rotation, and
//! Below-Plan 402 degradation).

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
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::default_notification_settings::DEFAULT_NOTIFICATION_SETTING_EVENTS;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnUpdate, UpdateBy};
use ou_domain_core::account_emails::{
    EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, format_seat_limit_reached_message, issue_license_token,
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, LicenseTokenClaims,
    TrustedLicenseKeyRing, LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::scim::{
    build_pg_scim_api_router, build_pg_scim_identity_router, PgScimApiState, PgScimStore,
    ScimConnectionConfig,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[path = "support/scim.rs"]
mod scim_service;

/// The SCIM store over `pool`, writing teams and memberships through the hooks the app registers.
fn scim_store(
    pool: &PgPool,
    is_billing_enabled: bool,
) -> Result<PgScimStore, Box<dyn std::error::Error>> {
    let service = scim_service::service(pool, is_billing_enabled, Arc::default())?;
    Ok(PgScimStore::new(pool.clone(), service, is_billing_enabled))
}

fn make_license_provider(valid: bool) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    license_provider(valid, None)
}

/// A license, `valid` or run out, for as many people as `user_limit` says.
fn license_provider(
    valid: bool,
    user_limit: Option<u64>,
) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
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

    let now = Utc::now();
    let inputs = if valid {
        let (_, tok) = issue_license_token(
            &kp,
            LicenseTokenClaims {
                iss: LICENSE_TOKEN_ISSUER.to_string(),
                aud: LICENSE_TOKEN_AUDIENCE.to_string(),
                sub: "scim-lic".to_string(),
                license_key: "scim-key".to_string(),
                company_name: "ScimCo".to_string(),
                user_limit,
                is_evaluation: false,
                features: vec!["*".to_string()],
                exp: (now + ChronoDuration::days(30)).timestamp(),
                iat: Some(now.timestamp()),
                instance_id: None,
                environment: None,
                can_be_white_labelled: Some(true),
            },
        )?;
        LicenseInputs {
            db_token: Some(tok),
            ..LicenseInputs::default()
        }
    } else {
        LicenseInputs {
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(60)),
            ..LicenseInputs::default()
        }
    };
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(inputs)),
        ring,
    )))
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn send_form(
    app: &Router,
    uri: &str,
    headers: &[Header],
    form: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(form.as_bytes().to_vec()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

#[tokio::test]
async fn pg_scim_project_status_page_bulk_oauth_and_secret_rotation() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let status_page_id = Uuid::new_v4();
    let project_scim_id = Uuid::new_v4();
    let sp_scim_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'ScimProj', 'scim-proj', 'Enterprise'),
                  ($2, 1, 'OtherProj', 'other-proj', 'Free')"#,
    )
    .bind(project_id)
    .bind(other_project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Main Status', 'main-status')"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let proj_bearer = "scim-proj-bearer-secret";
    let sp_bearer = "scim-sp-bearer-secret";
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta', $3, true, true, true)"#,
    )
    .bind(project_scim_id)
    .bind(project_id)
    .bind(ScimConnectionConfig::hash_secret(proj_bearer))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM"
           (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'Okta SP', $4, true, true)"#,
    )
    .bind(sp_scim_id)
    .bind(project_id)
    .bind(status_page_id)
    .bind(ScimConnectionConfig::hash_secret(sp_bearer))
    .execute(&pool)
    .await?;

    // Free-plan ProjectSCIM to verify Below-Plan 402 degradation in billing mode.
    let free_scim_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'FreeScim', $3, true, true, true)"#,
    )
    .bind(free_scim_id)
    .bind(other_project_id)
    .bind(ScimConnectionConfig::hash_secret("free-bearer"))
    .execute(&pool)
    .await?;

    let license = make_license_provider(true)?;
    let signing_key = TokenSigningKey::from_encryption_secret(Some("pg-scim-signing-key-test"));
    let state = Arc::new(PgScimApiState {
        license: license.clone(),
        token_signing_key: signing_key.clone(),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(scim_store(&pool, false)?),
    });
    assert!(format!("{state:?}").contains("PgScimApiState"));

    let ids = Identities::new();
    let p_str = ids.known_project(&project_id.to_string());
    let other_p_str = ids.known_project(&other_project_id.to_string());
    let admin_member = ids.member(
        p_str,
        &["ProjectOwner", "EditProjectSCIM", "EditStatusPageSCIM"],
    )?;
    let low_member = ids.member(p_str, &["ReadProject"])?;
    let other_member = ids.member(
        other_p_str,
        &["ProjectOwner", "EditProjectSCIM", "EditStatusPageSCIM"],
    )?;

    let id_app = build_pg_scim_identity_router(state.clone());
    let api_app = build_pg_scim_api_router(state.clone(), ids.auth());

    let proj_auth: Header = (
        "authorization",
        Box::leak(format!("Bearer {proj_bearer}").into_boxed_str()),
    );
    let sp_auth: Header = (
        "authorization",
        Box::leak(format!("Bearer {sp_bearer}").into_boxed_str()),
    );

    // ---- 1. Project SCIM discovery ----
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[("authorization", "Bearer wrong-token")],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            "/scim/v2/not-uuid/ServiceProviderConfig",
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Schemas"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ResourceTypes"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // ---- 2. Project SCIM Users CRUD + Filter + Pagination ----
    let (st, created) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Users"),
        &[proj_auth],
        Some(json!({
            "userName": "alice@scim.test",
            "displayName": "Alice Smith",
            "externalId": "ext-alice",
            "active": true,
            "name": { "formatted": "Alice Smith" },
            "emails": [{ "value": "alice@scim.test", "primary": true }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let alice_id = created["id"].as_str().ok_or("no alice id")?.to_string();

    // Re-POST existing user returns 409 Conflict with scimType=uniqueness (#14489 #6).
    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/scim/v2/{project_scim_id}/Users"),
            &[proj_auth],
            Some(json!({"userName": "alice@scim.test", "externalId": "ext-alice", "active": true}))
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );
    // Create an inactive user (active: false skips Unassigned membership).
    let (st, inactive_u) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Users"),
        &[proj_auth],
        Some(json!({"userName": "inactive@scim.test", "active": false})),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let inactive_id = inactive_u["id"]
        .as_str()
        .ok_or("no inactive id")?
        .to_string();

    // Missing email -> 400.
    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/scim/v2/{project_scim_id}/Users"),
            &[proj_auth],
            Some(json!({"active":true}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // List unfiltered, filtered by userName/id/externalId (with non-matching row skipped), invalid filter & unsupported attr.
    let (st, all_u) = send(
        &id_app,
        "GET",
        &format!("/scim/v2/{project_scim_id}/Users"),
        &[proj_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(all_u["totalResults"], 2);
    let (st, list) = send(
        &id_app,
        "GET",
        &format!("/scim/v2/{project_scim_id}/Users?filter=userName%20eq%20%22alice@scim.test%22&startIndex=1&count=10"),
        &[proj_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["totalResults"], 1);
    let (st, by_id) = send(
        &id_app,
        "GET",
        &format!("/scim/v2/{project_scim_id}/Users?filter=id%20eq%20%22{alice_id}%22"),
        &[proj_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(by_id["totalResults"], 1);
    let (st, by_ext) = send(
        &id_app,
        "GET",
        &format!("/scim/v2/{project_scim_id}/Users?filter=externalId%20eq%20%22ext-alice%22"),
        &[proj_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(by_ext["totalResults"], 1);
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users?filter=title%20eq%20%22CEO%22"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users?filter=invalid!!!filter"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Non-UUID user_id (404), non-string filter literal, and User with NULL name fallback!
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users/not-a-uuid"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users?filter=userName%20eq%20true"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    sqlx::query(r#"UPDATE "User" SET name = NULL WHERE _id = $1"#)
        .bind(Uuid::parse_str(&alice_id)?)
        .execute(&pool)
        .await?;
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Users/{}", Uuid::new_v4()),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            Some(json!({
                "userName": "alice@scim.test",
                "displayName": "Alice Updated",
                "externalId": "ext-alice-2",
                "active": true,
                "name": { "formatted": "Alice Updated" }
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // PATCH without active change (covers active=None), then PATCH active=false (deprovisions TeamMember), then reactivate.
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            Some(json!({"Operations": [{"op": "replace", "path": "displayName", "value": "Alice Patched"}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            Some(json!({"Operations": [{"op": "replace", "path": "active", "value": false}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            Some(json!({"Operations": [{"op": "replace", "value": { "active": true }}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // ---- 3. Project SCIM Groups CRUD + member sync ----
    let (st, grp) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Groups"),
        &[proj_auth],
        Some(json!({
            "displayName": "SRE Team",
            "members": [{ "value": alice_id }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let grp_id = grp["id"].as_str().ok_or("no group id")?.to_string();

    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/scim/v2/{project_scim_id}/Groups"),
            &[proj_auth],
            Some(json!({"displayName": "  "}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, gl) = send(
        &id_app,
        "GET",
        &format!("/scim/v2/{project_scim_id}/Groups?filter=displayName%20eq%20%22SRE%20Team%22"),
        &[proj_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gl["totalResults"], 1);
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/Groups/{}", Uuid::new_v4()),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            Some(json!({"displayName": "Platform SRE", "members": [{"value": alice_id}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // PUT without displayName (only members) & PATCH without rename (+ ignored op).
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            Some(json!({"members": [{"value": alice_id}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // PATCH removing alice alone (exercises before.difference(after) TeamMember soft-delete),
    // then PATCH adding alice back without rename (+ ignored op).
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            Some(json!({
                "Operations": [
                    { "op": "replace", "path": "externalId", "value": "ignored" },
                    { "op": "remove", "path": format!("members[value eq \"{alice_id}\"]") }
                ]
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            Some(json!({
                "Operations": [
                    { "op": "add", "path": "members", "value": [{ "value": alice_id }] }
                ]
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/scim/v2/{project_scim_id}/Groups/{grp_id}"),
            &[proj_auth],
            Some(json!({
                "Operations": [
                    { "op": "replace", "path": "displayName", "value": "Core SRE" },
                    { "op": "replace", "path": "members", "value": [{ "value": alice_id }] }
                ]
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // ---- 4. Project SCIM Bulk (invalid method 400 + valid bulk ops + failOnErrors stop) ----
    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/scim/v2/{project_scim_id}/Bulk"),
            &[proj_auth],
            Some(json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
                "Operations": [{ "method": "GET", "path": "/Users" }]
            })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, bulk_res) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Bulk"),
        &[proj_auth],
        Some(json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "failOnErrors": 2,
            "Operations": [
                { "method": "POST", "path": "/Users", "bulkId": "u1", "data": { "userName": "bob@scim.test", "active": true } },
                { "method": "POST", "path": "/Groups", "bulkId": "g1", "data": { "displayName": "Ops" } },
                { "method": "PUT", "path": format!("/Users/{alice_id}"), "data": { "userName": "alice@scim.test", "active": true } },
                { "method": "PATCH", "path": format!("/Users/{alice_id}"), "data": { "Operations": [{ "op": "replace", "path": "active", "value": true }] } },
                { "method": "PUT", "path": format!("/Groups/{grp_id}"), "data": { "displayName": "Bulk SRE", "members": [{"value": alice_id}] } },
                { "method": "PATCH", "path": format!("/Groups/{grp_id}"), "data": { "Operations": [{ "op": "replace", "path": "displayName", "value": "Bulk Patched SRE" }] } },
                { "method": "DELETE", "path": format!("/Users/{inactive_id}") },
                { "method": "DELETE", "path": format!("/Groups/{grp_id}") },
                { "method": "DELETE", "path": "/Unknown/123" }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bulk_res["Operations"].as_array().map(Vec::len), Some(9));
    // failOnErrors=1 halts after the first error.
    let (st, bulk_stop) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Bulk"),
        &[proj_auth],
        Some(json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "failOnErrors": 1,
            "Operations": [
                { "method": "DELETE", "path": "/Unknown/1" },
                { "method": "DELETE", "path": "/Unknown/2" }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bulk_stop["Operations"].as_array().map(Vec::len), Some(1));

    // Direct DELETE Group (with member + not found) and DELETE User (alice + not found).
    let (_, tmp_grp) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{project_scim_id}/Groups"),
        &[proj_auth],
        Some(json!({"displayName": "TempGrp", "members": [{"value": alice_id}]})),
    )
    .await?;
    let tmp_grp_id = tmp_grp["id"].as_str().ok_or("no tmp grp id")?.to_string();
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/scim/v2/{project_scim_id}/Groups/{tmp_grp_id}"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/scim/v2/{project_scim_id}/Groups/{}", Uuid::new_v4()),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/scim/v2/{project_scim_id}/Users/{alice_id}"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/scim/v2/{project_scim_id}/Users/{}", Uuid::new_v4()),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // ---- 5. StatusPage SCIM (full Schemas, ResourceTypes, Bulk, Users + session revocation!) ----
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/ServiceProviderConfig"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/Schemas"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/ResourceTypes"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Missing userName -> 400; create + re-create existing user.
    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
            &[sp_auth],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let told = ToldWorkflows::install(&pool);
    let (st, sp_user) = send(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[sp_auth],
        Some(json!({ "userName": "viewer@sp.test", "active": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let sp_uid = sp_user["id"].as_str().ok_or("no sp uid")?.to_string();
    // Re-create same userName returns existing record cleanly.
    assert_eq!(
        send(
            &id_app,
            "POST",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
            &[sp_auth],
            Some(json!({ "userName": "viewer@sp.test" }))
        )
        .await?
        .0,
        StatusCode::CREATED
    );

    // Create a StatusPagePrivateUserSession so deprovisioning revokes it!
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUserSession"
           (_id, version, "projectId", "statusPageId", "statusPagePrivateUserId", "refreshToken", "refreshTokenExpiresAt")
           VALUES ($1, 1, $2, $3, $4, 'rt-sp-1', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(status_page_id)
    .bind(Uuid::parse_str(&sp_uid)?)
    .bind(Utc::now() + ChronoDuration::hours(2))
    .execute(&pool)
    .await?;

    let (st, sp_list) = send(
        &id_app,
        "GET",
        &format!(
            "/status-page-scim/v2/{sp_scim_id}/Users?filter=userName%20eq%20%22viewer@sp.test%22"
        ),
        &[sp_auth],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_list["totalResults"], 1);
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users?filter=userName%20eq%20true"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{}", Uuid::new_v4()),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    // A link already mailed to the reader's old address works no more once the identity provider
    // gives them another (`StatusPagePrivateUserService`).
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUser"
           SET "resetPasswordToken" = 'a-link-mailed-to-the-old-address',
               "resetPasswordExpires" = now() + interval '1 hour'
           WHERE _id = $1"#,
    )
    .bind(Uuid::parse_str(&sp_uid)?)
    .execute(&pool)
    .await?;
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
            &[sp_auth],
            Some(json!({"userName": "viewer2@sp.test", "active": true}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (address, reset_link): (String, Option<String>) = sqlx::query_as(
        r#"SELECT email, "resetPasswordToken" FROM "StatusPagePrivateUser" WHERE _id = $1"#,
    )
    .bind(Uuid::parse_str(&sp_uid)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!((address.as_str(), reset_link), ("viewer2@sp.test", None));
    // PUT without userName and PATCH keeping active=true.
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
            &[sp_auth],
            Some(json!({"active": true}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
            &[sp_auth],
            Some(json!({"Operations": [{"op":"replace","path":"active","value":true}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &id_app,
            "PATCH",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
            &[sp_auth],
            Some(json!({"Operations": [{"op":"replace","path":"active","value":false}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Verify StatusPagePrivateUser was hard-deleted (cascading StatusPagePrivateUserSession, #14489 #11).
    let remaining_sp_users: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "StatusPagePrivateUser" WHERE _id = $1"#)
            .bind(Uuid::parse_str(&sp_uid)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(remaining_sp_users, 0);
    let remaining_sp_sessions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPagePrivateUserSession" WHERE "statusPagePrivateUserId" = $1"#,
    )
    .bind(Uuid::parse_str(&sp_uid)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_sp_sessions, 0);
    // The workflows that wait for a visitor heard when the identity provider added one and
    // removed them, once each.
    assert_eq!(told.created("StatusPagePrivateUser"), [sp_uid.as_str()]);
    assert_eq!(told.deleted("StatusPagePrivateUser"), [sp_uid]);

    // Direct DELETE StatusPage user (create fresh user first).
    let (_, sp_del_u) = send(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[sp_auth],
        Some(json!({"userName": "direct-del@sp.test"})),
    )
    .await?;
    let sp_del_id = sp_del_u["id"].as_str().ok_or("no sp del id")?.to_string();
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_del_id}"),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &id_app,
            "DELETE",
            &format!("/status-page-scim/v2/{sp_scim_id}/Users/{}", Uuid::new_v4()),
            &[sp_auth],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // StatusPage SCIM Bulk (POST, PUT, PATCH, DELETE live user, unknown path)!
    let (_, sp_live_u) = send(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[sp_auth],
        Some(json!({"userName": "live-bulk@sp.test"})),
    )
    .await?;
    let sp_live_id = sp_live_u["id"].as_str().ok_or("no sp live id")?.to_string();
    let (st, sp_bulk) = send(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Bulk"),
        &[sp_auth],
        Some(json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "Operations": [
                { "method": "POST", "path": "/Users", "bulkId": "sp1", "data": { "userName": "bulk@sp.test" } },
                { "method": "PUT", "path": format!("/Users/{sp_live_id}"), "data": { "userName": "live-bulk2@sp.test", "active": true } },
                { "method": "PATCH", "path": format!("/Users/{sp_live_id}"), "data": { "Operations": [{"op":"replace","path":"active","value":true}] } },
                { "method": "DELETE", "path": format!("/Users/{sp_live_id}") },
                { "method": "DELETE", "path": "/Unknown/123" }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_bulk["Operations"].as_array().map(Vec::len), Some(5));

    // ---- 6. OAuth Client Secret Rotation API & `/scim/oauth/token` ----
    assert_eq!(
        send(
            &api_app,
            "POST",
            "/project-scim/not-a-uuid/oauth-client-secret",
            &[admin_member, tenant(p_str)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
            &[],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
            &[low_member, tenant(p_str)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &api_app,
            "POST",
            &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
            &[other_member, tenant(other_p_str)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let (st, rot1) = send(
        &api_app,
        "POST",
        &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
        &[admin_member, tenant(p_str)],
        Some(json!({ "gracePeriodHours": 24 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let sec1 = rot1["clientSecret"]
        .as_str()
        .ok_or("no clientSecret")?
        .to_string();

    // Rotate again so sec1 becomes previous secret.
    let (st, rot2) = send(
        &api_app,
        "POST",
        &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
        &[admin_member, tenant(p_str)],
        Some(json!({ "gracePeriodHours": 24 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let sec2 = rot2["clientSecret"]
        .as_str()
        .ok_or("no clientSecret 2")?
        .to_string();

    // Exchange both primary (sec2) and previous (sec1) via `/scim/oauth/token` (form + Basic)!
    let (st, tok_resp) = send_form(
        &id_app,
        "/scim/oauth/token",
        &[],
        &format!("grant_type=client_credentials&client_id={project_scim_id}&client_secret={sec2}"),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let access_tok = tok_resp["access_token"]
        .as_str()
        .ok_or("no access_token")?
        .to_string();
    // Use OAuth access token on SCIM endpoint!
    let oauth_hdr: Header = (
        "authorization",
        Box::leak(format!("Bearer {access_tok}").into_boxed_str()),
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[oauth_hdr],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Previous secret via Basic auth works during grace window (keep its token to test revoked-secret 401 below).
    let basic = BASE64_STD.encode(format!("{project_scim_id}:{sec1}"));
    let basic_hdr: Header = (
        "authorization",
        Box::leak(format!("Basic {basic}").into_boxed_str()),
    );
    let (st, prev_tok_resp) = send_form(
        &id_app,
        "/scim/oauth/token",
        &[basic_hdr],
        "grant_type=client_credentials",
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let prev_access_tok = prev_tok_resp["access_token"]
        .as_str()
        .ok_or("no prev access_token")?
        .to_string();
    let prev_oauth_hdr: Header = (
        "authorization",
        Box::leak(format!("Bearer {prev_access_tok}").into_boxed_str()),
    );
    // Present Project OAuth access token to StatusPage route with same UUID -> wrong route_type (401).
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/status-page-scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[oauth_hdr],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // Missing grant_type, bad grant_type, missing client credentials, non-UUID client_id, & bad secret refused.
    assert_eq!(
        send_form(&id_app, "/scim/oauth/token", &[], "").await?.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_form(
            &id_app,
            "/scim/oauth/token",
            &[],
            "grant_type=client_credentials"
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_form(&id_app, "/scim/oauth/token", &[], "grant_type=password")
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_form(
            &id_app,
            "/scim/oauth/token",
            &[],
            "grant_type=client_credentials&client_id=not-uuid&client_secret=x"
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_form(
            &id_app,
            "/scim/oauth/token",
            &[],
            &format!(
                "grant_type=client_credentials&client_id={project_scim_id}&client_secret=wrong"
            )
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // Revoke previous project secret -> sec1 AND its previously issued access token now refused!
    let (rev_st, rev_body) = send(
        &api_app,
        "DELETE",
        &format!("/project-scim/{project_scim_id}/oauth-client-secret/previous"),
        &[admin_member, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(rev_st, StatusCode::OK);
    assert_eq!(
        rev_body,
        json!({
            "clientId": project_scim_id.to_string(),
            "previousClientSecretExpiresAt": null,
        })
    );
    assert_eq!(
        send_form(
            &id_app,
            "/scim/oauth/token",
            &[basic_hdr],
            "grant_type=client_credentials"
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &id_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[prev_oauth_hdr],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // StatusPage SCIM secret rotation + OAuth exchange + revoke previous.
    let (st, sp_rot) = send(
        &api_app,
        "POST",
        &format!("/status-page-scim/{sp_scim_id}/oauth-client-secret"),
        &[admin_member, tenant(p_str)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let sp_sec = sp_rot["clientSecret"]
        .as_str()
        .ok_or("no sp secret")?
        .to_string();
    assert_eq!(
        send_form(
            &id_app,
            "/scim/oauth/token",
            &[],
            &format!("grant_type=client_credentials&client_id={sp_scim_id}&client_secret={sp_sec}"),
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (sp_rev_st, sp_rev_body) = send(
        &api_app,
        "DELETE",
        &format!("/status-page-scim/{sp_scim_id}/oauth-client-secret/previous"),
        &[admin_member, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(sp_rev_st, StatusCode::OK);
    assert_eq!(
        sp_rev_body,
        json!({
            "clientId": sp_scim_id.to_string(),
            "previousClientSecretExpiresAt": null,
        })
    );

    // ---- 7. Below-Plan 402 degradation in billing mode & Unlicensed 403 ----
    // Seed a user & group on free_scim_id (via non-billing router) so below-plan PATCH/PUT/Bulk routes exercise all decisions.
    let free_auth: Header = ("authorization", "Bearer free-bearer");
    let (_, free_u) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{free_scim_id}/Users"),
        &[free_auth],
        Some(json!({"userName": "freeuser@free.test", "active": true})),
    )
    .await?;
    let free_uid = free_u["id"].as_str().ok_or("no free uid")?.to_string();
    let (_, free_g) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{free_scim_id}/Groups"),
        &[free_auth],
        Some(json!({"displayName": "FreeGrp", "members": [{"value": free_uid}]})),
    )
    .await?;
    let free_gid = free_g["id"].as_str().ok_or("no free gid")?.to_string();

    let billing_id_app = build_pg_scim_identity_router(Arc::new(PgScimApiState {
        license: license.clone(),
        token_signing_key: signing_key.clone(),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(scim_store(&pool, true)?),
    }));
    // Below-plan POST Users -> 402.
    assert_eq!(
        send(
            &billing_id_app,
            "POST",
            &format!("/scim/v2/{free_scim_id}/Users"),
            &[free_auth],
            Some(json!({"userName": "blocked@free.test"}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    // Below-plan PATCH User displayName only -> 402; PATCH User active=false -> AllowDeprovisionOnly (200).
    assert_eq!(
        send(
            &billing_id_app,
            "PATCH",
            &format!("/scim/v2/{free_scim_id}/Users/{free_uid}"),
            &[free_auth],
            Some(json!({"Operations": [{"op":"replace","path":"displayName","value":"Nope"}]}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &billing_id_app,
            "PATCH",
            &format!("/scim/v2/{free_scim_id}/Users/{free_uid}"),
            &[free_auth],
            Some(json!({"Operations": [{"op":"replace","path":"active","value":false}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Below-plan POST Group -> 402; a PUT Group that leaves its member out takes them out and
    // keeps the group's name (200); PATCH Group rename -> 402; PATCH Group replace members [] -> 200!
    assert_eq!(
        send(
            &billing_id_app,
            "POST",
            &format!("/scim/v2/{free_scim_id}/Groups"),
            &[free_auth],
            Some(json!({"displayName":"Nope"}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    let (status, emptied) = send(
        &billing_id_app,
        "PUT",
        &format!("/scim/v2/{free_scim_id}/Groups/{free_gid}"),
        &[free_auth],
        Some(json!({"displayName":"Nope","members":[]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{emptied}");
    assert_eq!(emptied["displayName"], json!("FreeGrp"));
    assert_eq!(emptied["members"].as_array().map(Vec::len).unwrap_or(0), 0);
    assert_eq!(
        send(
            &billing_id_app,
            "PATCH",
            &format!("/scim/v2/{free_scim_id}/Groups/{free_gid}"),
            &[free_auth],
            Some(json!({"Operations": [{"op":"replace","path":"displayName","value":"Blocked"}]}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &billing_id_app,
            "PATCH",
            &format!("/scim/v2/{free_scim_id}/Groups/{free_gid}"),
            &[free_auth],
            Some(json!({"Operations": [{"op":"replace","path":"members","value":[]}]}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Below-plan Bulk POST -> 402.
    assert_eq!(
        send(
            &billing_id_app,
            "POST",
            &format!("/scim/v2/{free_scim_id}/Bulk"),
            &[free_auth],
            Some(json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
                "Operations": [{ "method": "POST", "path": "/Users", "bulkId": "b1", "data": {"userName":"x@y.z"} }]
            }))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );

    let unlicensed_app = build_pg_scim_identity_router(Arc::new(PgScimApiState {
        license: make_license_provider(false)?,
        token_signing_key: signing_key.clone(),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(scim_store(&pool, false)?),
    }));
    assert_eq!(
        send(
            &unlicensed_app,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_form(
            &unlicensed_app,
            "/scim/oauth/token",
            &[],
            "grant_type=client_credentials"
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    // Closed pool returns 500 cleanly (SCIM route, OAuth token endpoint, secret rotate).
    let closed_state = Arc::new(PgScimApiState {
        license,
        token_signing_key: signing_key,
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(scim_store(&closed_pool().await, false)?),
    });
    let closed_id = build_pg_scim_identity_router(closed_state.clone());
    let closed_api = build_pg_scim_api_router(closed_state, ids.auth());
    assert_eq!(
        send(
            &closed_id,
            "GET",
            &format!("/scim/v2/{project_scim_id}/ServiceProviderConfig"),
            &[proj_auth],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send_form(
            &closed_id,
            "/scim/oauth/token",
            &[],
            &format!("grant_type=client_credentials&client_id={project_scim_id}&client_secret=x"),
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &closed_api,
            "POST",
            &format!("/project-scim/{project_scim_id}/oauth-client-secret"),
            &[admin_member, tenant(p_str)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    Ok(())
}

#[tokio::test]
async fn pg_scim_cloud_distinguishes_pending_invitations_from_accepted_members() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let scim_id = Uuid::new_v4();
    let bearer = "cloud-scim-bearer";

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'CloudProj', 'cloud-proj', 'Enterprise')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta Cloud', $3, true, true, true)"#,
    )
    .bind(scim_id)
    .bind(project_id)
    .bind(ScimConnectionConfig::hash_secret(bearer))
    .execute(&pool)
    .await?;

    let state = Arc::new(PgScimApiState {
        // Cloud (IS_BILLING_ENABLED=true) has no offline self-hosted Ed25519 license token (#16102).
        license: make_license_provider(false)?,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("cloud-scim-key")),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(scim_store(&pool, true)?),
    });
    let id_app = build_pg_scim_identity_router(state);
    let auth: Header = (
        "authorization",
        Box::leak(format!("Bearer {bearer}").into_boxed_str()),
    );

    // 1. Provisioning a new user on Cloud creates a pending invitation with truncated inviteeName.
    let long_name = format!("  {}  ", "A".repeat(120));
    let (st, created) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[auth],
        Some(json!({
            "userName": "cloud-invitee@scim.test",
            "displayName": long_name,
            "active": true
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let user_id = Uuid::parse_str(created["id"].as_str().ok_or("no cloud user id")?)?;

    let pending_row: (bool, Option<chrono::DateTime<Utc>>, Option<String>) = sqlx::query_as(
        r#"SELECT "hasAcceptedInvitation", "invitationAcceptedAt", "inviteeName"
           FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        !pending_row.0,
        "Cloud SCIM must invite rather than auto-accept"
    );
    assert!(pending_row.1.is_none());
    assert_eq!(pending_row.2.as_deref(), Some("A".repeat(100).as_str()));

    // 2. PUT while pending updates TeamMember.inviteeName without overwriting User.name.
    let original_user_name: Option<String> =
        sqlx::query_scalar(r#"SELECT name FROM "User" WHERE _id = $1"#)
            .bind(user_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{scim_id}/Users/{user_id}"),
            &[auth],
            Some(json!({
                "userName": "cloud-invitee@scim.test",
                "displayName": "Renamed Invitee",
                "active": true
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let updated_invitee_name: Option<String> = sqlx::query_scalar(
        r#"SELECT "inviteeName" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(updated_invitee_name.as_deref(), Some("Renamed Invitee"));
    let user_name_still_original: Option<String> =
        sqlx::query_scalar(r#"SELECT name FROM "User" WHERE _id = $1"#)
            .bind(user_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(user_name_still_original, original_user_name);

    // 3. Adding the pending invitee to a SCIM group keeps the membership pending and carries inviteeName.
    let (st, grp1) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{scim_id}/Groups"),
        &[auth],
        Some(json!({
            "displayName": "Cloud Ops",
            "members": [{ "value": user_id.to_string() }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let grp1_id = Uuid::parse_str(grp1["id"].as_str().ok_or("no grp1 id")?)?;
    let grp1_member: (bool, Option<String>) = sqlx::query_as(
        r#"SELECT "hasAcceptedInvitation", "inviteeName"
           FROM "TeamMember"
           WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(grp1_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert!(!grp1_member.0);
    assert_eq!(grp1_member.1.as_deref(), Some("Renamed Invitee"));

    // Blank displayName on PUT does not clobber inviteeName on pending invitations.
    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{scim_id}/Users/{user_id}"),
            &[auth],
            Some(json!({
                "userName": "cloud-invitee@scim.test",
                "displayName": "   ",
                "active": true
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let still_named: Option<String> = sqlx::query_scalar(
        r#"SELECT "inviteeName" FROM "TeamMember"
           WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(grp1_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_named.as_deref(), Some("Renamed Invitee"));

    // 4. Once the user accepts and has a verified email, subsequent SCIM group memberships auto-accept
    //    and seed default UserNotificationSetting rows, and PUT updates User.name.
    sqlx::query(r#"UPDATE "User" SET "isEmailVerified" = true WHERE _id = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "TeamMember"
           SET "hasAcceptedInvitation" = true, "invitationAcceptedAt" = NOW()
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let (st, grp2) = send(
        &id_app,
        "POST",
        &format!("/scim/v2/{scim_id}/Groups"),
        &[auth],
        Some(json!({
            "displayName": "Cloud SRE",
            "members": [{ "value": user_id.to_string() }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let grp2_id = Uuid::parse_str(grp2["id"].as_str().ok_or("no grp2 id")?)?;
    let grp2_accepted: bool = sqlx::query_scalar(
        r#"SELECT "hasAcceptedInvitation" FROM "TeamMember"
           WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(grp2_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert!(grp2_accepted);

    let notif_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        usize::try_from(notif_count)?,
        DEFAULT_NOTIFICATION_SETTING_EVENTS.len()
    );

    assert_eq!(
        send(
            &id_app,
            "PUT",
            &format!("/scim/v2/{scim_id}/Users/{user_id}"),
            &[auth],
            Some(json!({
                "userName": "cloud-invitee@scim.test",
                "displayName": "Accepted Member",
                "active": true
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let renamed_user: Option<String> =
        sqlx::query_scalar(r#"SELECT name FROM "User" WHERE _id = $1"#)
            .bind(user_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(renamed_user.as_deref(), Some("Accepted Member"));

    Ok(())
}

/// A project's SCIM connection: the headers its requests come with, and where its users are.
async fn insert_connection(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Header, String), Box<dyn std::error::Error>> {
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'Acme', $2, 'Enterprise')"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    let connection = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, 'Okta', $3, true, true)"#,
    )
    .bind(connection)
    .bind(project)
    .bind(ScimConnectionConfig::hash_secret("acme-okta-token"))
    .execute(pool)
    .await?;
    Ok((
        ("authorization", "Bearer acme-okta-token"),
        format!("/scim/v2/{connection}/Users"),
    ))
}

/// What the identity provider asks of `store`'s server.
fn identity_app(store: PgScimStore, license: Arc<LicenseProvider>) -> Router {
    build_pg_scim_identity_router(Arc::new(PgScimApiState {
        license,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("pg-scim-signing-key")),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(store),
    }))
}

/// SCIM makes no account past the seats of the license (#16864), counted as sign-up, invitations
/// and single sign-on count them (`EnterpriseLicenseSeatUtil`): the people of this server, and
/// those the other servers on the license reported. Whoever has an account has a seat already.
#[tokio::test]
async fn scim_makes_no_account_past_the_seats_its_server_shares() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (auth, users) = insert_connection(&pool, Uuid::new_v4()).await?;
    // Five seats. Three went to the people of another server and one to this one's Ada, who has
    // been reported, and one to Grace since.
    let [ours, other] = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "instanceId" = $1, "enterpriseLicenseCurrentUserCount" = 4,
               "enterpriseLicenseInstances" = $2
           WHERE _id = $3"#,
    )
    .bind(ours)
    .bind(json!([
        { "instanceId": ours.to_string(), "userCount": 1 },
        { "instanceId": other.to_string(), "userCount": 3 }
    ]))
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        r#"INSERT INTO "User" (_id, version, email, slug, "isEmailVerified")
           VALUES (gen_random_uuid(), 1, 'ada@acme.test', 'ada', true),
                  (gen_random_uuid(), 1, 'grace@acme.test', 'grace', true)"#,
    )
    .execute(&pool)
    .await?;
    let app = identity_app(scim_store(&pool, false)?, license_provider(true, Some(5))?);
    let create = |name: &'static str| {
        let body = json!({ "userName": name });
        let (app, users) = (&app, &users);
        async move { send(app, "POST", users, &[auth], Some(body)).await }
    };
    let refused = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
        "status": "400",
        "scimType": "invalidValue",
        "detail": format_seat_limit_reached_message(5, 5),
    });

    assert_eq!(
        create("alan@acme.test").await?,
        (StatusCode::BAD_REQUEST, refused.clone())
    );
    let accounts: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "User""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(accounts, 2);
    let (status, ada) = create("ada@acme.test").await?;
    assert_eq!(status, StatusCode::CREATED, "{ada}");

    // Grace leaves, and her seat is Alan's at once: not only after the next daily report.
    sqlx::query(r#"UPDATE "User" SET "deletedAt" = NOW() WHERE email = 'grace@acme.test'"#)
        .execute(&pool)
        .await?;
    let (status, alan) = create("alan@acme.test").await?;
    assert_eq!(status, StatusCode::CREATED, "{alan}");
    assert_eq!(
        create("edsger@acme.test").await?,
        (StatusCode::BAD_REQUEST, refused)
    );
    Ok(())
}

/// Each write of an address: its table, and what the write says of who made it.
type AddressChanges = Arc<Mutex<Vec<(String, Value)>>>;

struct AddressChangeSpy(AddressChanges);

#[async_trait]
impl ModelHooks for AddressChangeSpy {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("email") {
            let said = json!([update_by.props.is_root, update_by.misc_data_props]);
            self.0.lock().push((ctx.table.table_name.to_string(), said));
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// An address SCIM changes is the organization's identity provider's change (#16871), for the
/// email to the address the person had to say so: an account's, and a status page private user's.
#[tokio::test]
async fn an_address_scim_changes_is_the_identity_providers_change() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    let (auth, users) = insert_connection(&pool, project).await?;
    let [page, page_connection] = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Acme Status', 'acme-status')"#,
    )
    .bind(page)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM"
           (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'Okta', $4, true, true)"#,
    )
    .bind(page_connection)
    .bind(project)
    .bind(page)
    .bind(ScimConnectionConfig::hash_secret("acme-okta-token"))
    .execute(&pool)
    .await?;

    let changes = AddressChanges::default();
    let mut hooks = scim_service::hooks(&pool, Arc::default())?;
    for table in ["User", "StatusPagePrivateUser"] {
        hooks.register_additional(table, Arc::new(AddressChangeSpy(Arc::clone(&changes))))?;
    }
    let service = scim_service::service_with(hooks, &pool, false)?;
    let store = PgScimStore::new(pool.clone(), service, false);
    let app = identity_app(store, make_license_provider(true)?);
    let page_users = format!("/status-page-scim/v2/{page_connection}/Users");
    for users in [&users, &page_users] {
        let person = json!({ "userName": "old@acme.test" });
        let (status, made) = send(&app, "POST", users, &[auth], Some(person)).await?;
        assert_eq!(status, StatusCode::CREATED, "{users}: {made}");
        let uri = format!("{users}/{}", made["id"].as_str().ok_or("an id")?);
        // The first names it again, as SCIM does with every push: that changes nothing.
        for name in ["old@acme.test", "new@acme.test"] {
            let change = json!({
                "Operations": [{ "op": "replace", "path": "userName", "value": name }]
            });
            let (status, body) = send(&app, "PATCH", &uri, &[auth], Some(change)).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        }
    }
    let by_provider = json!([
        true,
        { EMAIL_ADDRESS_CHANGED_BY_KEY: EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER }
    ]);
    assert_eq!(
        *changes.lock(),
        [
            ("User".to_string(), by_provider.clone()),
            ("StatusPagePrivateUser".to_string(), by_provider)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn scim_log_clips_overlong_fields_for_project_and_status_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    let (auth, users) = insert_connection(&pool, project).await?;
    sqlx::query(r#"UPDATE "ProjectSCIM" SET "enablePushGroups" = true WHERE "projectId" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let [page, page_connection] = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Long Log Status', 'long-log-status')"#,
    )
    .bind(page)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM"
           (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'Okta', $4, true, true)"#,
    )
    .bind(page_connection)
    .bind(project)
    .bind(page)
    .bind(ScimConnectionConfig::hash_secret("acme-okta-token"))
    .execute(&pool)
    .await?;

    let store = scim_store(&pool, false)?;
    let app = identity_app(store, make_license_provider(true)?);

    let long_segment = "x".repeat(600);
    let long_email = format!("{}@acme.test", "e".repeat(120));
    let long_group = "g".repeat(150);
    let groups = users.replace("/Users", "/Groups");
    let page_users = format!("/status-page-scim/v2/{page_connection}/Users");

    // Project SCIM: >500-char request path, >100-char email, and >100-char group name.
    let _ = send(
        &app,
        "GET",
        &format!("{users}/{long_segment}"),
        &[auth],
        None,
    )
    .await?;
    let _ = send(
        &app,
        "POST",
        &users,
        &[auth],
        Some(json!({ "userName": long_email })),
    )
    .await?;
    let _ = send(
        &app,
        "POST",
        &groups,
        &[auth],
        Some(json!({ "displayName": long_group })),
    )
    .await?;

    // Status Page SCIM: >500-char request path and >100-char email.
    let _ = send(
        &app,
        "GET",
        &format!("{page_users}/{long_segment}"),
        &[auth],
        None,
    )
    .await?;
    let _ = send(
        &app,
        "POST",
        &page_users,
        &[auth],
        Some(json!({ "userName": long_email })),
    )
    .await?;

    let proj_rows: Vec<(Uuid, String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "requestPath", "affectedUserEmail", "affectedGroupName"
           FROM "ProjectSCIMLog" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        proj_rows.len(),
        3,
        "every project SCIM request must be logged: {proj_rows:?}"
    );
    assert!(proj_rows
        .iter()
        .all(|(id, _, _, _)| id.get_version_num() == 7));
    assert!(proj_rows
        .iter()
        .any(|(_, path, _, _)| path.chars().count() == 500));
    assert!(proj_rows
        .iter()
        .any(|(_, _, email, _)| email.as_deref().map(|s| s.chars().count()) == Some(100)));
    assert!(proj_rows
        .iter()
        .any(|(_, _, _, group)| group.as_deref().map(|s| s.chars().count()) == Some(100)));

    let page_rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "requestPath", "affectedUserEmail"
           FROM "StatusPageSCIMLog" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        page_rows.len(),
        2,
        "every status page SCIM request must be logged: {page_rows:?}"
    );
    assert!(page_rows.iter().all(|(id, _, _)| id.get_version_num() == 7));
    assert!(page_rows
        .iter()
        .any(|(_, path, _)| path.chars().count() == 500));
    assert!(page_rows
        .iter()
        .any(|(_, _, email)| email.as_deref().map(|s| s.chars().count()) == Some(100)));
    Ok(())
}
