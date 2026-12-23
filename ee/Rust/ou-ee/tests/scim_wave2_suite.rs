//! Wave 2 SCIM parity suite (`#13987`, `#13989`, `#14243`):
//! - OAuth client-secret responses (`clientId`, 64-hex `clientSecret`, ISO expiries, `tokenEndpoint`,
//!   `200 OK` on DELETE previous) and HS256/HS384/HS512 SCIM access tokens (`#13989`)
//! - `autoProvisionUsers`, `autoDeprovisionUsers`, `enablePushGroups`, default teams
//!   (`"ProjectScimTeam"`), group adoption by `displayName` returning `200 OK` (`SCIMGroupMatch`),
//!   authenticate-before-JSON + 50 MiB / 1M-value limits, and `getScimStoppedMessage("Scale")` (`#13987`)
//! - `ProjectSCIM` & `StatusPageSCIM` `ModelHooks` (auto-generate, SHA-256 hash at rest, return
//!   plaintext once on create, hash on update, key-rotation & legacy-plaintext verification) and
//!   sanitized `"ProjectSCIMLog"` / `"StatusPageSCIMLog"` writes (`#14243`).

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use aws_lc_rs::hmac;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::ProjectAuthState;
use ou_db_pg::{
    AuditEmitter, AuditEvent, DbError, EditionWriteGate, InteractionProps, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::pg_scim::{
    build_pg_scim_api_router, build_pg_scim_identity_router, register_scim_model_hooks,
    PgScimApiState, PgScimStore, ScimBearerTokenHooks, PROJECT_AUTO_DEPROVISION_DISABLED,
    PROJECT_AUTO_PROVISION_DISABLED, PROJECT_SCIM_TABLE, STATUS_PAGE_AUTO_DEPROVISION_DISABLED,
    STATUS_PAGE_AUTO_PROVISION_DISABLED, STATUS_PAGE_SCIM_TABLE,
};
use ou_ee::scim::{
    evaluate_below_plan_scim, generate_scim_client_secret, get_scim_stopped_message,
    hash_scim_bearer_token, is_same_scim_name, is_stored_bearer_hash,
    member_ids_from_member_filter, normalize_scim_name, parse_scim_filter,
    parse_scim_json_body_with_limits, plan_scim_group_patch, read_scim_access_token,
    scim_client_secret_fingerprint, scim_group_patch_below_plan, BelowPlanDecision,
    ScimConnectionConfig, ScimConnectionType, ScimGroupPatchAction, ScimUpdateBelowPlan,
    MAX_SCIM_FILTER_LENGTH, SCIM_REQUIRED_PLAN,
};
use parking_lot::RwLock;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[path = "support/scim.rs"]
mod scim_service;

/// The SCIM store over `pool`, writing teams and memberships through the hooks the app registers.
fn scim_store(
    pool: &sqlx::PgPool,
    is_billing_enabled: bool,
) -> Result<PgScimStore, Box<dyn std::error::Error>> {
    let service = scim_service::service(pool, is_billing_enabled, Arc::default())?;
    Ok(PgScimStore::new(pool.clone(), service, is_billing_enabled))
}

fn active_license() -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            is_billing_enabled: true,
            ..Default::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

fn sign_raw_hmac_jwt(
    alg_name: &str,
    alg: hmac::Algorithm,
    secret: &str,
    payload: &Value,
) -> String {
    let header = URL_SAFE_NO_PAD.encode(format!(r#"{{"alg":"{alg_name}","typ":"JWT"}}"#));
    let claims = URL_SAFE_NO_PAD.encode(payload.to_string());
    let signing_input = format!("{header}.{claims}");
    let key = hmac::Key::new(alg, secret.as_bytes());
    let sig = URL_SAFE_NO_PAD.encode(hmac::sign(&key, signing_input.as_bytes()).as_ref());
    format!("{signing_input}.{sig}")
}

async fn send_raw(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> TestResult<(StatusCode, axum::http::HeaderMap, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Ok((status, resp_headers, parsed))
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResult<(StatusCode, axum::http::HeaderMap, Value)> {
    let mut hdrs = headers.to_vec();
    let bytes = match body {
        Some(v) => {
            hdrs.push(("content-type", "application/json"));
            serde_json::to_vec(&v)?
        }
        None => Vec::new(),
    };
    send_raw(app, method, uri, &hdrs, bytes).await
}

fn is_64_lower_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[tokio::test]
async fn scim_unit_and_in_memory_parity_13987_13989() -> TestResult {
    // 1. Secret generation, bearer hash helpers, name normalization, and stopped message.
    let s1 = generate_scim_client_secret();
    let s2 = generate_scim_client_secret();
    assert!(is_64_lower_hex(&s1));
    assert!(is_64_lower_hex(&s2));
    assert_ne!(s1, s2);

    let hashed = hash_scim_bearer_token(&s1, "enc-secret");
    assert!(is_stored_bearer_hash(&hashed));
    assert!(!is_stored_bearer_hash(&s1));
    assert_eq!(
        normalize_scim_name("  Platform\u{00A0}\tOps  "),
        "Platform Ops"
    );
    assert!(is_same_scim_name("  Platform\tOps ", "platform ops"));
    assert!(!is_same_scim_name("   ", "   "));

    let expected_stopped = get_scim_stopped_message(SCIM_REQUIRED_PLAN);
    assert!(expected_stopped.contains("SCIM provisioning needs the Scale plan."));
    assert!(expected_stopped.contains("upgrade the project to Scale"));

    // 2. Bearer verification across sha256$ (plain + current/previous encryption secret),
    //    bare 64-hex SHA-256 (rejecting raw hash), and legacy unhashed plaintext.
    let mut cfg = ScimConnectionConfig {
        id: Uuid::new_v4(),
        scope_id: Uuid::new_v4().to_string(),
        below_plan: false,
        project_plan: Some("Free".to_string()),
        bearer_token_hash: Some(hashed.clone()),
        oauth_client_secret_hash: Some(ScimConnectionConfig::hash_secret("sec-1")),
        oauth_client_secret_expires_at: Some(Utc::now() + ChronoDuration::days(30)),
        oauth_previous_client_secret_hash: None,
        oauth_previous_client_secret_expires_at: None,
    };
    assert!(!cfg.verify_bearer_token_with_secrets("", Some("enc-secret"), None));
    assert!(!cfg.verify_bearer_token_with_secrets(&hashed, Some("enc-secret"), None));
    assert!(cfg.verify_bearer_token_with_secrets(&s1, Some("enc-secret"), None));
    assert!(cfg.verify_bearer_token_with_secrets(&s1, Some("new-secret"), Some("enc-secret")));
    assert!(!cfg.verify_bearer_token_with_secrets(&s1, Some("other"), Some("also-other")));

    // Plain sha256$<sha256(token)> works even without encryption_secret.
    cfg.bearer_token_hash = Some(format!(
        "sha256${}",
        ScimConnectionConfig::hash_secret("plain-tok")
    ));
    assert!(cfg.verify_bearer_token("plain-tok"));
    // Bare 64-hex legacy_hash_bare with encryption_secret works while rejecting raw hash.
    let bare_salted = ou_crypto::legacy_hash_bare("salted-tok", "enc-secret");
    cfg.bearer_token_hash = Some(bare_salted.clone());
    assert!(!cfg.verify_bearer_token_with_secrets(&bare_salted, Some("enc-secret"), None));
    assert!(cfg.verify_bearer_token_with_secrets("salted-tok", Some("enc-secret"), None));
    // Legacy unhashed plaintext token works.
    cfg.bearer_token_hash = Some("legacy-unhashed-token".to_string());
    assert!(cfg.verify_bearer_token("legacy-unhashed-token"));
    assert!(!cfg.verify_bearer_token("wrong-token"));

    // 3. JWT HS256 / HS384 / HS512 acceptance + malformed/time-claim rejections (#13989).
    let signing_key =
        TokenSigningKey::from_encryption_secret(Some("wave2-scim-signing-secret-key-01"));
    let conn_id = cfg.id.to_string();
    let fp = scim_client_secret_fingerprint(&ScimConnectionConfig::hash_secret("sec-1"));
    let now = Utc::now();
    let valid_payload = json!({
        "purpose": "scim-access-token",
        "scimConnectionId": conn_id.to_lowercase(),
        "scimConnectionType": "project",
        "secret": fp,
        "nbf": (now - ChronoDuration::seconds(10)).timestamp(),
        "exp": (now + ChronoDuration::seconds(3600)).timestamp(),
    });
    for (alg_name, alg) in [
        ("HS256", hmac::HMAC_SHA256),
        ("HS384", hmac::HMAC_SHA384),
        ("HS512", hmac::HMAC_SHA512),
    ] {
        let tok = sign_raw_hmac_jwt(alg_name, alg, signing_key.active_key(), &valid_payload);
        let claims = read_scim_access_token(&signing_key, &tok, &conn_id, now)
            .ok_or(format!("{alg_name} token must verify"))?;
        assert_eq!(claims.connection_type, ScimConnectionType::Project);
        assert_eq!(claims.secret_fingerprint, fp);
    }
    // Unsupported alg, bad base64, future nbf, invalid nbf, expired exp, invalid exp, non-object payload.
    let bad_alg = sign_raw_hmac_jwt(
        "RS256",
        hmac::HMAC_SHA256,
        signing_key.active_key(),
        &valid_payload,
    );
    assert!(read_scim_access_token(&signing_key, &bad_alg, &conn_id, now).is_none());
    let future_nbf = sign_raw_hmac_jwt(
        "HS384",
        hmac::HMAC_SHA384,
        signing_key.active_key(),
        &json!({ "purpose": "scim-access-token", "scimConnectionId": conn_id.to_lowercase(), "scimConnectionType": "project", "secret": fp, "nbf": (now + ChronoDuration::seconds(60)).timestamp() }),
    );
    assert!(read_scim_access_token(&signing_key, &future_nbf, &conn_id, now).is_none());
    let bad_nbf = sign_raw_hmac_jwt(
        "HS256",
        hmac::HMAC_SHA256,
        signing_key.active_key(),
        &json!({ "nbf": "later" }),
    );
    assert!(read_scim_access_token(&signing_key, &bad_nbf, &conn_id, now).is_none());
    let expired_exp = sign_raw_hmac_jwt(
        "HS512",
        hmac::HMAC_SHA512,
        signing_key.active_key(),
        &json!({ "purpose": "scim-access-token", "scimConnectionId": conn_id.to_lowercase(), "scimConnectionType": "project", "secret": fp, "exp": (now - ChronoDuration::seconds(1)).timestamp() }),
    );
    assert!(read_scim_access_token(&signing_key, &expired_exp, &conn_id, now).is_none());
    let bad_exp = sign_raw_hmac_jwt(
        "HS256",
        hmac::HMAC_SHA256,
        signing_key.active_key(),
        &json!({ "exp": "never" }),
    );
    assert!(read_scim_access_token(&signing_key, &bad_exp, &conn_id, now).is_none());
    let array_payload = sign_raw_hmac_jwt(
        "HS256",
        hmac::HMAC_SHA256,
        signing_key.active_key(),
        &json!([1, 2]),
    );
    assert!(read_scim_access_token(&signing_key, &array_payload, &conn_id, now).is_none());
    assert!(read_scim_access_token(&signing_key, "!!!.!!!.!!!", &conn_id, now).is_none());
    // 4-part JWT and JWT without `exp` claim are handled cleanly.
    assert!(read_scim_access_token(&signing_key, "a.b.c.d", &conn_id, now).is_none());
    let no_exp_jwt = sign_raw_hmac_jwt(
        "HS256",
        hmac::HMAC_SHA256,
        signing_key.active_key(),
        &json!({
            "purpose": "scim-access-token",
            "scimConnectionId": conn_id.to_lowercase(),
            "scimConnectionType": "project",
            "secret": fp,
        }),
    );
    assert!(read_scim_access_token(&signing_key, &no_exp_jwt, &conn_id, now).is_some());

    // 4. Body size and JSON value-count limits (#13987).
    let too_big = parse_scim_json_body_with_limits(b"12345", 4, 100)
        .err()
        .ok_or("expected 413 for size")?;
    assert_eq!(too_big.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bad_json = parse_scim_json_body_with_limits(b"{bad", 100, 100)
        .err()
        .ok_or("expected 400 for syntax")?;
    assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);
    let too_many = parse_scim_json_body_with_limits(br#"{"a":[1,2,3],"b":{"c":4}}"#, 100, 5)
        .err()
        .ok_or("expected 413 for value count")?;
    assert_eq!(too_many.status(), StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

#[tokio::test]
async fn pg_scim_hooks_flags_adoption_logs_and_oauth_parity() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let enc_secret = Arc::new(RwLock::new("wave2-pg-enc-secret".to_string()));
    // Exercise Debug & empty-secret fallback on ScimBearerTokenHooks.
    let empty_hooks = ScimBearerTokenHooks::new(Arc::new(RwLock::new(String::new())));
    assert!(format!("{empty_hooks:?}").contains("ScimBearerTokenHooks"));
    let mut hooks = PgHookRegistry::new();
    register_scim_model_hooks(&mut hooks, Arc::clone(&enc_secret))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );

    // Seed Project + StatusPage + Default Team + Editable/System Teams.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'SCIM Wave2 Org', $2, 'Scale')"#,
    )
    .bind(project_id)
    .bind(format!("scim-w2-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let status_page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'SCIM Status', $3)"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .bind(format!("sp-w2-{}", status_page_id.simple()))
    .execute(&pool)
    .await?;

    let default_team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isTeamEditable")
           VALUES ($1, 1, $2, 'Default SCIM Team', $3, true)"#,
    )
    .bind(default_team_id)
    .bind(project_id)
    .bind(format!("def-team-{}", default_team_id.simple()))
    .execute(&pool)
    .await?;

    let editable_team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isTeamEditable")
           VALUES ($1, 1, $2, 'engineering', $3, true)"#,
    )
    .bind(editable_team_id)
    .bind(project_id)
    .bind(format!("eng-team-{}", editable_team_id.simple()))
    .execute(&pool)
    .await?;

    let system_team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isTeamEditable")
           VALUES ($1, 1, $2, 'Owners', $3, false)"#,
    )
    .bind(system_team_id)
    .bind(project_id)
    .bind(format!("owners-team-{}", system_team_id.simple()))
    .execute(&pool)
    .await?;

    // ---- 1. ProjectSCIM & StatusPageSCIM ModelHooks (#14243) ----
    let proj_scim_table = ou_db_pg::find_table(PROJECT_SCIM_TABLE).ok_or("no ProjectSCIM")?;
    let sp_scim_table = ou_db_pg::find_table(STATUS_PAGE_SCIM_TABLE).ok_or("no StatusPageSCIM")?;
    let root = InteractionProps::root();

    // Create ProjectSCIM WITHOUT bearerToken -> auto-generated 64-hex plaintext returned ONCE,
    // while PostgreSQL stores sha256$<hex>!
    let mut create_data = Map::new();
    create_data.insert("projectId".into(), json!(project_id.to_string()));
    create_data.insert("name".into(), json!("Okta Main"));
    create_data.insert("autoProvisionUsers".into(), json!(true));
    create_data.insert("autoDeprovisionUsers".into(), json!(true));
    create_data.insert("enablePushGroups".into(), json!(false));
    let created = service
        .create(proj_scim_table, create_data, &root, Vec::new())
        .await?;
    let proj_scim_id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    let plain_bearer = created.record["bearerToken"]
        .as_str()
        .ok_or("missing returned plaintext bearerToken")?
        .to_string();
    assert!(is_64_lower_hex(&plain_bearer));

    let stored_bearer: String =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ProjectSCIM" WHERE _id = $1"#)
            .bind(proj_scim_id)
            .fetch_one(&pool)
            .await?;
    assert!(is_stored_bearer_hash(&stored_bearer));
    assert_ne!(stored_bearer, plain_bearer);

    // Link default team in "ProjectScimTeam".
    sqlx::query(r#"INSERT INTO "ProjectScimTeam" ("projectScimId", "teamId") VALUES ($1, $2)"#)
        .bind(proj_scim_id)
        .bind(default_team_id)
        .execute(&pool)
        .await?;

    // Create StatusPageSCIM WITH wrapped HashedString bearerToken + already-hashed create + update hash!
    let mut sp_create = Map::new();
    sp_create.insert("projectId".into(), json!(project_id.to_string()));
    sp_create.insert("statusPageId".into(), json!(status_page_id.to_string()));
    sp_create.insert("name".into(), json!("SP Okta"));
    sp_create.insert(
        "bearerToken".into(),
        json!({ "_type": "HashedString", "value": "sp-initial-plain-token" }),
    );
    sp_create.insert("autoProvisionUsers".into(), json!(true));
    sp_create.insert("autoDeprovisionUsers".into(), json!(true));
    let sp_created = service
        .create(sp_scim_table, sp_create, &root, Vec::new())
        .await?;
    let sp_scim_id = Uuid::parse_str(sp_created.record["_id"].as_str().ok_or("no sp id")?)?;
    assert_eq!(
        sp_created.record["bearerToken"],
        json!("sp-initial-plain-token")
    );
    // Update bearerToken -> hashed in DB.
    let mut sp_upd = Map::new();
    sp_upd.insert("bearerToken".into(), json!("sp-rotated-plain-token"));
    service
        .update_one_by_id(sp_scim_table, sp_scim_id, sp_upd, None, &root)
        .await?;
    let sp_stored: String =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "StatusPageSCIM" WHERE _id = $1"#)
            .bind(sp_scim_id)
            .fetch_one(&pool)
            .await?;
    assert!(is_stored_bearer_hash(&sp_stored));

    // Also test creating a row with an already-hashed sha256$<hex> token and empty-secret fallback hook.
    let mut prehashed_data = Map::new();
    prehashed_data.insert("projectId".into(), json!(project_id.to_string()));
    prehashed_data.insert("name".into(), json!("Prehashed"));
    prehashed_data.insert("bearerToken".into(), json!(stored_bearer.clone()));
    prehashed_data.insert("autoProvisionUsers".into(), json!(false));
    prehashed_data.insert("autoDeprovisionUsers".into(), json!(false));
    let disabled_created = service
        .create(proj_scim_table, prehashed_data, &root, Vec::new())
        .await?;
    let disabled_scim_id =
        Uuid::parse_str(disabled_created.record["_id"].as_str().ok_or("no id")?)?;
    // Empty or whitespace-only encryption_secret MUST fail closed on BOTH create and update
    // instead of silently substituting literal `"secret"`.
    let mut empty_hook_reg = PgHookRegistry::new();
    register_scim_model_hooks(
        &mut empty_hook_reg,
        Arc::new(RwLock::new("   ".to_string())),
    )?;
    let empty_secret_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: empty_hook_reg,
            ..PgServiceConfig::default()
        },
    );
    let mut sp_disabled_data = Map::new();
    sp_disabled_data.insert("projectId".into(), json!(project_id.to_string()));
    sp_disabled_data.insert("statusPageId".into(), json!(status_page_id.to_string()));
    sp_disabled_data.insert("name".into(), json!("SP Disabled"));
    sp_disabled_data.insert("bearerToken".into(), json!(12345));
    sp_disabled_data.insert("autoProvisionUsers".into(), json!(false));
    sp_disabled_data.insert("autoDeprovisionUsers".into(), json!(false));
    let empty_create_err = empty_secret_svc
        .create(sp_scim_table, sp_disabled_data.clone(), &root, Vec::new())
        .await;
    assert!(
        matches!(empty_create_err, Err(ou_db_pg::props::DbError::BadData(ref msg)) if msg.contains("Encryption secret is not configured")),
        "empty secret create must fail closed: {empty_create_err:?}"
    );
    let mut empty_upd = Map::new();
    empty_upd.insert("bearerToken".into(), json!("cannot-hash-without-secret"));
    let empty_upd_err = empty_secret_svc
        .update_one_by_id(sp_scim_table, sp_scim_id, empty_upd, None, &root)
        .await;
    assert!(
        matches!(empty_upd_err, Err(ou_db_pg::props::DbError::BadData(ref msg)) if msg.contains("Encryption secret is not configured")),
        "empty secret update must fail closed: {empty_upd_err:?}"
    );

    // Create a second StatusPageSCIM hashed under a previous encryption secret with flags
    // disabled + non-string bearerToken (falls back to generated) to verify rehash-on-use.
    let mut prev_hook_reg = PgHookRegistry::new();
    register_scim_model_hooks(
        &mut prev_hook_reg,
        Arc::new(RwLock::new("wave2-prev-enc-secret".to_string())),
    )?;
    let prev_secret_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: prev_hook_reg,
            ..PgServiceConfig::default()
        },
    );
    let sp_disabled_created = prev_secret_svc
        .create(sp_scim_table, sp_disabled_data, &root, Vec::new())
        .await?;
    let sp_disabled_id =
        Uuid::parse_str(sp_disabled_created.record["_id"].as_str().ok_or("no id")?)?;
    let sp_disabled_token = sp_disabled_created.record["bearerToken"]
        .as_str()
        .ok_or("no sp_disabled token")?
        .to_string();

    // ---- 2. Live PgScimApiState using the hook-hashed bearer tokens ----
    let signing_key = TokenSigningKey::from_encryption_secret(Some("wave2-pg-signing-key-01"));
    let store = Arc::new(scim_store(&pool, true)?.with_encryption_secrets(
        "wave2-pg-enc-secret".to_string(),
        Some("wave2-prev-enc-secret".to_string()),
    ));
    let state = Arc::new(PgScimApiState {
        license: active_license(),
        token_signing_key: signing_key.clone(),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::clone(&store),
    });
    let ids = Identities::new();
    let p_str = ids.known_project(&project_id.to_string());
    ids.resolver().add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let owner = ids.member(p_str, &["ProjectOwner"])?;
    let id_app = build_pg_scim_identity_router(Arc::clone(&state));
    let api_app = build_pg_scim_api_router(Arc::clone(&state), ids.auth());

    let proj_auth = format!("Bearer {plain_bearer}");
    let sp_auth = "Bearer sp-rotated-plain-token";
    let sp_disabled_auth = format!("Bearer {sp_disabled_token}");
    let raw_hash_auth = format!("Bearer {stored_bearer}");

    // Presenting the raw stored sha256$<hex> hash is REFUSED (401)!
    let (st, _, _) = send_json(
        &id_app,
        "GET",
        &format!("/scim/v2/{proj_scim_id}/ServiceProviderConfig"),
        &[("authorization", &raw_hash_auth)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Unauthenticated invalid JSON -> 401 (auth BEFORE JSON parse on PG routes!).
    let (st, _, _) = send_raw(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Users"),
        &[],
        b"{broken".to_vec(),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, err_json) = send_raw(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Users"),
        &[("authorization", &proj_auth)],
        b"{broken".to_vec(),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err_json["scimType"], json!("invalidSyntax"));

    // ---- 3. Default teams ("ProjectScimTeam") when enablePushGroups = false (#14243) ----
    let (st, _, alice) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Users"),
        &[("authorization", &proj_auth)],
        Some(json!({
            "userName": "alice@wave2.test",
            "displayName": "Alice W2",
            "password": "must-be-redacted-in-logs",
            "active": true
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let alice_id = Uuid::parse_str(alice["id"].as_str().ok_or("no alice id")?)?;
    assert!(alice.get("unassignedTeam").is_none());
    assert_eq!(alice["meta"]["resourceType"], json!("User"));
    let alice_in_default: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(default_team_id)
    .bind(alice_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(alice_in_default, 1);

    // Deactivate & reactivate Alice -> re-added to default team!
    let (st, _, _) = send_json(
        &id_app,
        "PATCH",
        &format!("/scim/v2/{proj_scim_id}/Users/{alice_id}"),
        &[("authorization", &proj_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, reactivated) = send_json(
        &id_app,
        "PATCH",
        &format!("/scim/v2/{proj_scim_id}/Users/{alice_id}"),
        &[("authorization", &proj_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": true }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(reactivated.get("unassignedTeam").is_none());
    assert_eq!(reactivated["active"], json!(true));

    // ---- 4. Group adoption by displayName returning 200 OK (#13987) ----
    // Pre-existing editable unlinked team "engineering" -> adopted, renamed to "Engineering", 200 OK!
    let (st, _, adopted_g) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({
            "displayName": "Engineering",
            "members": [{ "value": alice_id.to_string() }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(adopted_g["id"], json!(editable_team_id.to_string()));
    assert_eq!(adopted_g["displayName"], json!("Engineering"));
    assert_eq!(adopted_g["members"].as_array().map(Vec::len), Some(1));

    // Bulk POST of existing exact group also adopts with "200".
    let (st, _, bulk_adopt) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Bulk"),
        &[("authorization", &proj_auth)],
        Some(json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "Operations": [
                { "method": "POST", "path": "/Groups", "bulkId": "b1", "data": { "displayName": "Engineering" } }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bulk_adopt["Operations"][0]["status"], json!("200"));

    // Non-editable system team "Owners": different case creates NEW team (201), exact spelling adopts (200).
    let (st, _, lower_owners) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({ "displayName": "owners" })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    assert_ne!(lower_owners["id"], json!(system_team_id.to_string()));
    let (st, _, exact_owners) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({ "displayName": "Owners" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exact_owners["id"], json!(system_team_id.to_string()));

    // ---- 5. autoProvisionUsers=false & autoDeprovisionUsers=false (#13987, #14243) ----
    // Project SCIM with autoProvisionUsers=false refuses POST /Users with 400.
    let (st, _, err_ap) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{disabled_scim_id}/Users"),
        &[("authorization", &proj_auth)],
        Some(json!({ "userName": "blocked@wave2.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err_ap["detail"], json!(PROJECT_AUTO_PROVISION_DISABLED));

    // Seed a user on disabled_scim_id -> DELETE refused (400), PATCH active=false leaves TeamMember intact!
    sqlx::query(
        r#"INSERT INTO "ProjectSCIMUser" (_id, version, "projectId", "projectScimId", "userId", "isActive", "userName")
           VALUES ($1, 1, $2, $3, $4, true, 'alice@wave2.test')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(disabled_scim_id)
    .bind(alice_id)
    .execute(&pool)
    .await?;
    let (st, _, err_ad) = send_json(
        &id_app,
        "DELETE",
        &format!("/scim/v2/{disabled_scim_id}/Users/{alice_id}"),
        &[("authorization", &proj_auth)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err_ad["detail"], json!(PROJECT_AUTO_DEPROVISION_DISABLED));
    let (st, _, _) = send_json(
        &id_app,
        "PATCH",
        &format!("/scim/v2/{disabled_scim_id}/Users/{alice_id}"),
        &[("authorization", &proj_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let still_member: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(alice_id)
    .fetch_one(&pool)
    .await?;
    assert!(still_member >= 1);

    // StatusPage SCIM with autoProvisionUsers=false / autoDeprovisionUsers=false.
    let (st, _, sp_ap_err) = send_json(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_disabled_id}/Users"),
        &[("authorization", &sp_disabled_auth)],
        Some(json!({ "userName": "spblocked@wave2.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        sp_ap_err["detail"],
        json!(STATUS_PAGE_AUTO_PROVISION_DISABLED)
    );
    let (st, _, sp_u) = send_json(
        &id_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[("authorization", sp_auth)],
        Some(json!({ "userName": "viewer@wave2.test", "secret": "hide-me", "nested": [{ "token": "t1" }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let sp_uid = sp_u["id"].as_str().ok_or("no sp uid")?.to_string();
    let (st, _, sp_ad_err) = send_json(
        &id_app,
        "DELETE",
        &format!("/status-page-scim/v2/{sp_disabled_id}/Users/{sp_uid}"),
        &[("authorization", &sp_disabled_auth)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        sp_ad_err["detail"],
        json!(STATUS_PAGE_AUTO_DEPROVISION_DISABLED)
    );
    // Deactivating via PATCH on sp_disabled_id leaves StatusPagePrivateUser alive!
    let (st, _, sp_deact) = send_json(
        &id_app,
        "PATCH",
        &format!("/status-page-scim/v2/{sp_disabled_id}/Users/{sp_uid}"),
        &[("authorization", &sp_disabled_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_deact["active"], json!(false));
    let sp_alive: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPagePrivateUser" WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::parse_str(&sp_uid)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sp_alive, 1);

    // ---- 6. Verify ProjectSCIMLog & StatusPageSCIMLog rows & redaction (#14243) ----
    let proj_logs: Vec<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "operationType", status, "logBody" FROM "ProjectSCIMLog" WHERE "projectScimId" = $1"#,
    )
    .bind(proj_scim_id)
    .fetch_all(&pool)
    .await?;
    assert!(!proj_logs.is_empty());
    assert!(proj_logs.iter().any(|(op, st, body)| {
        op == "CreateUser"
            && st == "Success"
            && body.as_deref().is_some_and(|b| {
                b.contains("[REDACTED]") && !b.contains("must-be-redacted-in-logs")
            })
    }));
    assert!(proj_logs
        .iter()
        .any(|(op, st, _)| op == "CreateGroup" && st == "Success"));

    let sp_logs: Vec<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "operationType", status, "logBody" FROM "StatusPageSCIMLog" WHERE "statusPageScimId" = $1"#,
    )
    .bind(sp_scim_id)
    .fetch_all(&pool)
    .await?;
    assert!(sp_logs.iter().any(|(op, st, body)| {
        op == "CreateUser"
            && st == "Success"
            && body.as_deref().is_some_and(|b| {
                b.contains("[REDACTED]") && !b.contains("hide-me") && !b.contains("t1")
            })
    }));

    // ---- 7. PG OAuth client-secret response contract & HS384/HS512 live token auth (#13989) ----
    let tenant_str = project_id.to_string();
    let (st, hdrs, rot1) = send_json(
        &api_app,
        "POST",
        &format!("/project-scim/{proj_scim_id}/oauth-client-secret"),
        &[owner, ("tenantid", &tenant_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(rot1["clientId"], json!(proj_scim_id.to_string()));
    let sec1 = rot1["clientSecret"].as_str().ok_or("no secret")?;
    assert!(is_64_lower_hex(sec1));
    assert!(rot1["clientSecretExpiresAt"].is_string());
    assert!(rot1["previousClientSecretExpiresAt"].is_null());
    assert_eq!(
        rot1["tokenEndpoint"],
        json!("https://oneuptime.test/identity/scim/oauth/token")
    );

    // Sign an HS384 token referencing sec1's fingerprint and call live PG SCIM route!
    let fp1 = scim_client_secret_fingerprint(&ScimConnectionConfig::hash_secret(sec1));
    let hs384 = sign_raw_hmac_jwt(
        "HS384",
        hmac::HMAC_SHA384,
        signing_key.active_key(),
        &json!({
            "purpose": "scim-access-token",
            "scimConnectionId": proj_scim_id.to_string(),
            "scimConnectionType": "project",
            "secret": fp1,
            "exp": (Utc::now() + ChronoDuration::hours(1)).timestamp(),
        }),
    );
    let (st, _, _) = send_json(
        &id_app,
        "GET",
        &format!("/scim/v2/{proj_scim_id}/ServiceProviderConfig"),
        &[("authorization", &format!("Bearer {hs384}"))],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Second rotation populates previousClientSecretExpiresAt; DELETE previous returns 200 OK with body.
    let (st, _, rot2) = send_json(
        &api_app,
        "POST",
        &format!("/project-scim/{proj_scim_id}/oauth-client-secret"),
        &[owner, ("tenantid", &tenant_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(rot2["previousClientSecretExpiresAt"].is_string());
    let (st, _, rev) = send_json(
        &api_app,
        "DELETE",
        &format!("/project-scim/{proj_scim_id}/oauth-client-secret/previous"),
        &[owner, ("tenantid", &tenant_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        rev,
        json!({
            "clientId": proj_scim_id.to_string(),
            "previousClientSecretExpiresAt": null,
        })
    );

    // ---- 8. Below-plan 402 plan-specific wording & SCIM log recording (#13987) ----
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Free' WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let expected_msg = get_scim_stopped_message(SCIM_REQUIRED_PLAN);
    let (st, _, p402) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Users"),
        &[("authorization", &proj_auth)],
        Some(json!({ "userName": "free-denied@wave2.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(p402["detail"], json!(expected_msg));
    let (st, _, g402) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({ "displayName": "FreeDeniedGroup" })),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(g402["detail"], json!(expected_msg));
    let (st, _, patch_u402) = send_json(
        &id_app,
        "PATCH",
        &format!("/scim/v2/{proj_scim_id}/Users/{alice_id}"),
        &[("authorization", &proj_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "displayName", "value": "No" }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(patch_u402["detail"], json!(expected_msg));
    // Also check CreateGroup bad request log path (missing displayName).
    let (st, _, _) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    // Restore Scale plan and verify CreateGroup bad request (400) & UpdateUser not-found (404) log error paths.
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Scale' WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (st, _, _) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_json(
        &id_app,
        "PATCH",
        &format!("/scim/v2/{proj_scim_id}/Users/{}", Uuid::new_v4()),
        &[("authorization", &proj_auth)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Empty encryption secret leaves default intact; dropping ProjectSCIMLog proves fail-open SCIM logging.
    let default_store = scim_store(&pool, false)?.with_encryption_secrets(String::new(), None);
    assert_eq!(default_store.encryption_secret(), "secret");
    sqlx::query(r#"DROP TABLE "ProjectSCIMLog" CASCADE"#)
        .execute(&pool)
        .await?;
    let (st, _, _) = send_json(
        &id_app,
        "POST",
        &format!("/scim/v2/{proj_scim_id}/Groups"),
        &[("authorization", &proj_auth)],
        Some(json!({ "displayName": "FailOpenLogGroup" })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    Ok(())
}

/// A SCIM connection can add people to any team of its project, Owners included, so only
/// someone who may hand on every permission saves one (Node's `SsoProviderTeamGrant`,
/// `SCIM_SAVE_REFUSAL_MESSAGE`). Saving one takes Project Owner (Node's table rule), so a Project
/// Admin is refused outright; a Project Owner whose Project Owner reaches only some labels, or
/// only what they own, may not hand on every permission and is refused in Node's words, whether
/// adding a connection or changing one; a Project Owner over the whole project saves it.
#[tokio::test]
async fn pg_a_scim_connection_is_saved_only_by_someone_who_may_hand_on_every_permission(
) -> TestResult {
    use ou_db_pg::grant_ceiling::SCIM_SAVE_REFUSAL_MESSAGE;
    use ou_db_pg::{DbError, PermissionScope, UserPermission, UserTenantAccessPermission};

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_scim_model_hooks(&mut hooks, Arc::new(RwLock::new("scim-save-secret".into())))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'SCIM Save Org', $2, 'Scale')"#,
    )
    .bind(project_id)
    .bind(format!("scim-save-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let project = project_id.to_string();
    let holding = |row: UserPermission| {
        let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project));
        props.user_tenant_access_permission.insert(
            project.clone(),
            UserTenantAccessPermission {
                permissions: vec![row],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };
    let label = Uuid::new_v4().to_string();
    let admin = holding(UserPermission::allow("ProjectAdmin"));
    let narrowed_owners = [
        holding(UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::allow("ProjectOwner").with_labels([label.as_str()])
        }),
        holding(UserPermission {
            scope: Some(PermissionScope::Owned),
            ..UserPermission::allow("ProjectOwner")
        }),
    ];
    let owner = holding(UserPermission::allow("ProjectOwner"));
    let table = ou_db_pg::find_table(PROJECT_SCIM_TABLE).ok_or("no ProjectSCIM")?;
    let connection = |name: &str| {
        let mut data = Map::new();
        data.insert("projectId".into(), json!(project));
        data.insert("name".into(), json!(name));
        data
    };
    let db = &pool;
    let count = move || async move {
        sqlx::query_scalar::<_, i64>(r#"SELECT count(*) FROM "ProjectSCIM" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(db)
            .await
    };
    let name_of = move |id: Uuid| async move {
        sqlx::query_scalar::<_, String>(r#"SELECT name FROM "ProjectSCIM" WHERE _id = $1"#)
            .bind(id)
            .fetch_one(db)
            .await
    };

    // A Project Admin adds no connection: saving one takes Project Owner.
    let refused = service
        .create(table, connection("Admin's Okta"), &admin, Vec::new())
        .await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "an admin's SCIM connection was not refused: {refused:?}"
    );
    // Nor does a Project Owner who may not hand on every permission.
    for narrowed in &narrowed_owners {
        let refused = service
            .create(table, connection("Narrowed Okta"), narrowed, Vec::new())
            .await;
        match refused {
            Err(DbError::NotAuthorized(message)) => {
                assert_eq!(message, SCIM_SAVE_REFUSAL_MESSAGE);
            }
            other => return Err(format!("a narrowed owner's SCIM connection: {other:?}").into()),
        }
    }
    assert_eq!(count().await?, 0);

    // A Project Owner over the whole project adds one.
    let created = service
        .create(table, connection("Owner's Okta"), &owner, Vec::new())
        .await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    assert_eq!(count().await?, 1);

    // The narrowed owners change it no more than they could add it; the owner can.
    for narrowed in &narrowed_owners {
        let mut rename = Map::new();
        rename.insert("name".into(), json!("Renamed by a narrowed owner"));
        let refused = service
            .update_one_by_id(table, id, rename, None, narrowed)
            .await;
        match refused {
            Err(DbError::NotAuthorized(message)) => {
                assert_eq!(message, SCIM_SAVE_REFUSAL_MESSAGE);
            }
            other => return Err(format!("a narrowed owner's SCIM change: {other:?}").into()),
        }
    }
    assert_eq!(name_of(id).await?, "Owner's Okta");
    let mut rename = Map::new();
    rename.insert("name".into(), json!("Renamed by the owner"));
    let written = service
        .update_one_by_id(table, id, rename, None, &owner)
        .await?;
    assert_eq!(written, 1);
    assert_eq!(name_of(id).await?, "Renamed by the owner");
    Ok(())
}

#[test]
fn scim_filter_below_plan_group_patch_and_secret_edge_cases() -> TestResult {
    // parse_scim_filter edge cases (in rlib so they merge with route-level filter tests).
    assert!(parse_scim_filter("   ")?.is_empty());
    assert!(parse_scim_filter(&"a".repeat(MAX_SCIM_FILTER_LENGTH + 1)).is_err());
    assert!(parse_scim_filter("(userName eq \"a\")").is_err());
    assert!(parse_scim_filter("not eq \"a\"").is_err());
    assert!(parse_scim_filter("! eq \"a\"").is_err());
    assert!(parse_scim_filter("emails[value eq \"a\"").is_err());
    assert!(parse_scim_filter("userName eq \"a\" or id eq \"b\"").is_err());
    assert!(parse_scim_filter("userName eq \"a\" and ").is_err());
    assert!(parse_scim_filter("userName eq ").is_err());
    assert!(parse_scim_filter("userName eq \"unterminated").is_err());
    let escaped = parse_scim_filter(
        r#"userName eq "a\"b" and active eq false and active eq true and count eq 7 and emails[value eq "x@y.com"]"#,
    )?;
    assert_eq!(escaped.len(), 5);
    assert_eq!(escaped[0].value, json!("a\"b"));
    assert_eq!(escaped[1].value, json!(false));
    assert_eq!(escaped[2].value, json!(true));
    assert_eq!(escaped[3].value, json!(7));
    assert_eq!(escaped[4].sub_attribute.as_deref(), Some("value"));

    // evaluate_below_plan_scim edge cases.
    assert_eq!(
        evaluate_below_plan_scim(true, &Method::PUT, "Users", None),
        BelowPlanDecision::Reject402
    );
    assert!(matches!(
        evaluate_below_plan_scim(
            true,
            &Method::PUT,
            "Users",
            Some(&json!({ "active": "false" }))
        ),
        BelowPlanDecision::AllowDeprovisionOnly(_)
    ));
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::PUT,
            "Users",
            Some(&json!({ "active": "true" }))
        ),
        BelowPlanDecision::Reject402
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::PATCH,
            "Users",
            Some(&json!({
                "Operations": [
                    { "op": "replace", "path": "a".repeat(257), "value": false },
                    { "op": "replace", "path": "active", "value": "maybe" },
                    { "op": "replace", "path": "active", "value": 123 }
                ]
            }))
        ),
        BelowPlanDecision::Reject402
    );
    assert_eq!(
        evaluate_below_plan_scim(
            true,
            &Method::POST,
            "Bulk",
            Some(&json!({
                "Operations": [{ "method": "DELETE", "path": "/Users/1" }]
            }))
        ),
        BelowPlanDecision::Allow
    );
    assert_eq!(
        evaluate_below_plan_scim(true, &Method::POST, "Unknown", Some(&json!({}))),
        BelowPlanDecision::Reject402
    );

    // plan_scim_group_patch & scim_group_patch_below_plan edge cases.
    assert!(plan_scim_group_patch(None).is_empty());
    let actions = plan_scim_group_patch(Some(&json!([
        { "op": "replace", "value": { "displayName": "Team B", "members": [{ "value": "u1" }], "other": 1 } },
        { "op": "add", "value": { "members": [{ "value": "u2" }] } },
        { "op": "replace", "value": { "other": 1 } },
        { "op": "remove", "path": "members", "value": { "value": "u1" } },
        { "op": "add", "path": "members", "value": 99 },
        { "op": "replace", "path": "members", "value": [{ "value": "u1" }] },
        { "op": "noop", "path": "members" },
        { "op": "remove", "path": "other" },
        { "op": "remove", "path": "members[value eq \"u1\" or value eq \"u2\"]" }
    ])));
    assert_eq!(actions.len(), 10);
    assert_eq!(
        member_ids_from_member_filter("members[value eq \"u1\"\n]"),
        None
    );
    assert_eq!(
        member_ids_from_member_filter("members[value eq \"u1\" or value eq \"u2\"]"),
        Some(vec!["u1".to_string(), "u2".to_string()])
    );
    let current = BTreeSet::from(["u1".to_string()]);
    let (verdict, _) = scim_group_patch_below_plan(
        &[
            ScimGroupPatchAction::RemoveMembers(vec!["u1".to_string()]),
            ScimGroupPatchAction::Ignored,
        ],
        "Team A",
        &current,
    );
    assert_eq!(verdict, ScimUpdateBelowPlan::Removal);
    let (verdict_add_existing, _) = scim_group_patch_below_plan(
        &[ScimGroupPatchAction::AddMembers(vec!["u1".to_string()])],
        "Team A",
        &current,
    );
    assert_eq!(verdict_add_existing, ScimUpdateBelowPlan::NoChange);
    let (verdict_add, _) = scim_group_patch_below_plan(
        &[ScimGroupPatchAction::AddMembers(vec!["u2".to_string()])],
        "Team A",
        &current,
    );
    assert_eq!(verdict_add, ScimUpdateBelowPlan::Refused);

    // match_oauth_client_secret empty + read_scim_access_token over max length.
    let cfg = ScimConnectionConfig {
        id: Uuid::new_v4(),
        scope_id: "p1".to_string(),
        below_plan: false,
        project_plan: None,
        bearer_token_hash: None,
        oauth_client_secret_hash: None,
        oauth_client_secret_expires_at: None,
        oauth_previous_client_secret_hash: None,
        oauth_previous_client_secret_expires_at: None,
    };
    assert_eq!(cfg.match_oauth_client_secret("", Utc::now()), None);
    let signing_key = TokenSigningKey::from_encryption_secret(Some("scim-wave2-secret"));
    assert!(read_scim_access_token(&signing_key, &"x".repeat(4097), "cid", Utc::now()).is_none());
    Ok(())
}

#[derive(Default)]
struct RecordingAuditEmitter {
    tables: parking_lot::Mutex<Vec<String>>,
}

#[async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.tables.lock().push(event.table_name);
    }
}

#[tokio::test]
async fn a4_t5_02_oauth_secret_routes_enforce_label_scope_billing_and_license_gates() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let sp_a = Uuid::new_v4();
    let sp_b = Uuid::new_v4();
    let sp_scim_a = Uuid::new_v4();
    let sp_scim_b = Uuid::new_v4();
    let proj_scim_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'Label Scoped Org', $2, 'Scale')"#,
    )
    .bind(project_id)
    .bind(format!("label-scim-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (lid, name) in [(label_a, "LabelA"), (label_b, "LabelB")] {
        sqlx::query(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("{}-{}", name.to_ascii_lowercase(), lid.simple()))
        .execute(&pool)
        .await?;
    }
    for (sp_id, label_id, sp_scim_id, name) in [
        (sp_a, label_a, sp_scim_a, "SP A"),
        (sp_b, label_b, sp_scim_b, "SP B"),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(sp_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sp-{}", sp_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
            .bind(sp_id)
            .bind(label_id)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSCIM"
               (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
               VALUES ($1, 1, $2, $3, $4, 'tok', true, true)"#,
        )
        .bind(sp_scim_id)
        .bind(project_id)
        .bind(sp_id)
        .bind(format!("SCIM {name}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'Proj SCIM', 'tok', true, true, false)"#,
    )
    .bind(proj_scim_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let mut hooks = PgHookRegistry::new();
    register_scim_model_hooks(&mut hooks, Arc::new(RwLock::new("secret".to_string())))?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            rbac: RbacEngine::new().with_billing_enabled(true),
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgScimStore::new(pool.clone(), svc, true));
    let signing_key = TokenSigningKey::from_encryption_secret(Some("a4-t5-02-secret"));
    let ids = Identities::new();
    let p_str = project_id.to_string();
    ids.resolver().add_project(ProjectAuthState {
        project_id: p_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    // User with ReadProjectStatusPage + ReadStatusPageSSO + EditStatusPageSSO scoped ONLY to label_a.
    let label_a_uid = Uuid::new_v4().to_string();
    ids.resolver().set_user_tenant_permissions(
        &label_a_uid,
        &p_str,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectStatusPage").with_labels([label_a.to_string()]),
                UserPermission::allow("ReadStatusPageSSO").with_labels([label_a.to_string()]),
                UserPermission::allow("EditStatusPageSSO").with_labels([label_a.to_string()]),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let label_a_user = ids.session_of(&label_a_uid, false)?;
    let owner = ids.member(&p_str, &["ProjectOwner"])?;

    let api_app = build_pg_scim_api_router(
        Arc::new(PgScimApiState {
            license: active_license(),
            token_signing_key: signing_key.clone(),
            public_url: "https://oneuptime.test".to_string(),
            store,
        }),
        ids.auth(),
    );

    // 1. Label-scoped RBAC: label_a user CAN rotate & revoke StatusPage A, and the audit log is
    //    told of each change. The first secret replaces none, so there is no previous one to take
    //    back yet: that revoke changes nothing, and the log has nothing to say of it.
    let entries = || {
        let tables = audit.tables.lock();
        tables.iter().filter(|t| *t == "StatusPageSCIM").count()
    };
    for (method, path, entries_after, what) in [
        ("POST", "oauth-client-secret", 1, "the first secret"),
        (
            "DELETE",
            "oauth-client-secret/previous",
            1,
            "nothing to take back",
        ),
        ("POST", "oauth-client-secret", 2, "the second secret"),
        (
            "DELETE",
            "oauth-client-secret/previous",
            3,
            "the first secret taken back",
        ),
    ] {
        let (st, _, answer) = send_json(
            &api_app,
            method,
            &format!("/status-page-scim/{sp_scim_a}/{path}"),
            &[label_a_user, ("tenantid", &p_str)],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{what}: {answer}");
        assert_eq!(entries(), entries_after, "{what}");
    }

    // 2. Label-scoped RBAC: label_a user CANNOT rotate OR revoke StatusPage B (404 when PgService updates 0 rows!).
    let (st, _, err_b) = send_json(
        &api_app,
        "POST",
        &format!("/status-page-scim/{sp_scim_b}/oauth-client-secret"),
        &[label_a_user, ("tenantid", &p_str)],
        None,
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "out-of-label rotate must fail: {err_b}"
    );
    let (st, _, err_b_rev) = send_json(
        &api_app,
        "DELETE",
        &format!("/status-page-scim/{sp_scim_b}/oauth-client-secret/previous"),
        &[label_a_user, ("tenantid", &p_str)],
        None,
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "out-of-label revoke must fail: {err_b_rev}"
    );

    // 3. Billing plan gate: downgrading project plan to Free blocks OAuth secret rotation with 402!
    ids.resolver().add_project(ProjectAuthState {
        project_id: p_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (st, _, plan_err) = send_json(
        &api_app,
        "POST",
        &format!("/project-scim/{proj_scim_id}/oauth-client-secret"),
        &[owner, ("tenantid", &p_str)],
        None,
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::PAYMENT_REQUIRED,
        "Free plan must be refused: {plan_err}"
    );

    // 4. Enterprise edition gate: PgService with a denying EditionWriteGate refuses rotation!
    #[derive(Debug)]
    struct DenyScimEditionGate;
    impl EditionWriteGate for DenyScimEditionGate {
        fn check_table_write(&self, _table_name: &str) -> Result<(), DbError> {
            Err(DbError::PaymentRequired(
                "Enterprise license required".to_string(),
            ))
        }
        fn check_column_writes(
            &self,
            _table_name: &str,
            _data: &Map<String, Value>,
        ) -> Result<(), DbError> {
            Ok(())
        }
    }
    ids.resolver().add_project(ProjectAuthState {
        project_id: p_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let unlicensed_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            rbac: RbacEngine::new()
                .with_billing_enabled(false)
                .with_edition_gate(Arc::new(DenyScimEditionGate)),
            ..PgServiceConfig::default()
        },
    ));
    let unlicensed_app = build_pg_scim_api_router(
        Arc::new(PgScimApiState {
            license: active_license(),
            token_signing_key: signing_key,
            public_url: "https://oneuptime.test".to_string(),
            store: Arc::new(PgScimStore::new(pool, unlicensed_svc, false)),
        }),
        ids.auth(),
    );
    let (st, _, lic_err) = send_json(
        &unlicensed_app,
        "POST",
        &format!("/project-scim/{proj_scim_id}/oauth-client-secret"),
        &[owner, ("tenantid", &p_str)],
        None,
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::PAYMENT_REQUIRED,
        "edition gate must refuse secret rotation: {lic_err}"
    );
    Ok(())
}
