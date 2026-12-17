//! Live-PostgreSQL and mock-ClickHouse integration tests for Wave 2 Governance:
//! - `#14139`: `POST /api/session-length/preview` accepting all five nullable `GlobalConfig`
//!   columns (including empty body), `getSessionLengthSettingProblem` validation, DB-clock
//!   `NOW()` counting, idle timeouts (`lastActiveAt`), and standard vs SSO (`isGlobalLogin`).
//! - `#14241`: `PgAuditLogRecorder` enriching `resourceType` (singular display name),
//!   `resourceName`, `rootResourceType`/`rootResourceId`, redacted `changes` diffs,
//!   immediate `Project` cache invalidation via `PgAuditProjectHook`, and SSO-aware
//!   `AuditLog:EndSessionsThatRanOut` with exact `SessionEndReason::revoked_reason()` values.

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_auth::session_length::{SessionEndReason, SessionLengthRule, SessionLengths};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::session_audit::{SessionAuditAction, SessionAuditEvent, SessionOwner};
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_ee::governance::{
    build_governance_api_router, build_pg_session_length_router, build_redacted_audit_changes,
    register_governance_model_hooks, resolve_audit_resource_metadata, AuditLogRecorder,
    BrandingSettings, GovernanceApiState, HelpAndSupportSettings, PgAuditLogRecorder,
    PgAuditRecorderCell, PgGovernanceApiState, PgGovernanceStore, AUDIT_LOG_REDACTED_VALUE,
    PROJECT_TABLE, SESSION_EXPIRED_REVOKED_REASON,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::session_length::{
    get_session_length_setting_problem, parse_session_length_preview,
    SEPARATE_SSO_SESSION_LENGTHS_PROBLEM, SESSION_IDLE_TIMEOUT_PROBLEM, SESSION_LENGTH_PROBLEM,
};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_license(valid: bool) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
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
                sub: "gov-w2".to_string(),
                license_key: "gov-w2-key".to_string(),
                company_name: "GovW2Co".to_string(),
                user_limit: None,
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

async fn send_raw(
    app: &Router,
    uri: &str,
    headers: &[Header],
    raw_body: Vec<u8>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method("POST").uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(raw_body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn start_mock_clickhouse() -> Result<
    (
        ClickHouseClient,
        Arc<Mutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    ),
    Box<dyn std::error::Error>,
> {
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);
    let app = Router::new().route(
        "/",
        post(
            move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let cap = Arc::clone(&cap_clone);
                async move {
                    let raw = if headers
                        .get("content-encoding")
                        .and_then(|v| v.to_str().ok())
                        == Some("gzip")
                    {
                        let child = std::process::Command::new("gzip")
                            .arg("-dc")
                            .stdin(std::process::Stdio::piped())
                            .stdout(std::process::Stdio::piped())
                            .spawn()
                            .ok();
                        if let Some(mut c) = child {
                            if let Some(mut stdin) = c.stdin.take() {
                                let _ = std::io::Write::write_all(&mut stdin, &body);
                            }
                            c.wait_with_output().map(|o| o.stdout).unwrap_or_default()
                        } else {
                            Vec::new()
                        }
                    } else {
                        body.to_vec()
                    };
                    let text = String::from_utf8_lossy(&raw);
                    for line in text.lines() {
                        let trimmed = line.trim();
                        if trimmed.starts_with('{') {
                            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                                cap.lock().push(val);
                            }
                        }
                    }
                    (StatusCode::OK, "")
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
    Ok((ch, captured, handle))
}

#[tokio::test]
async fn session_length_preview_validation_idle_and_sso_rules() -> TestResult {
    // 1. Unit validation parity with Node's getSessionLengthSettingProblem & parseSessionLengthPreview.
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &Value::Null),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &json!(15)),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &json!(525_600)),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &json!(14)),
        Some(SESSION_LENGTH_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &json!(525_601)),
        Some(SESSION_LENGTH_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("ssoSessionLengthInMinutes", &json!("60")),
        Some(SESSION_LENGTH_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("sessionLengthInMinutes", &json!(15.5)),
        Some(SESSION_LENGTH_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("sessionIdleTimeoutInMinutes", &json!(15)),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("sessionIdleTimeoutInMinutes", &json!(43_200)),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("sessionIdleTimeoutInMinutes", &json!(14)),
        Some(SESSION_IDLE_TIMEOUT_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("ssoSessionIdleTimeoutInMinutes", &json!(43_201)),
        Some(SESSION_IDLE_TIMEOUT_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("useSeparateSsoSessionLengths", &json!(true)),
        None
    );
    assert_eq!(
        get_session_length_setting_problem("useSeparateSsoSessionLengths", &json!("yes")),
        Some(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM)
    );
    assert_eq!(
        get_session_length_setting_problem("unknownColumn", &json!(123)),
        None
    );

    assert_eq!(
        parse_session_length_preview(b"")?,
        SessionLengths::default()
    );
    assert_eq!(
        parse_session_length_preview(b"   ")?,
        SessionLengths::default()
    );
    assert_eq!(
        parse_session_length_preview(b"[]")?,
        SessionLengths::default()
    );
    assert!(parse_session_length_preview(b"{bad").is_err());

    let separate = parse_session_length_preview(
        br#"{"sessionLengthInMinutes":120,"sessionIdleTimeoutInMinutes":30,"useSeparateSsoSessionLengths":true,"ssoSessionLengthInMinutes":480,"ssoSessionIdleTimeoutInMinutes":60}"#,
    )?;
    assert_eq!(separate.standard.length_in_minutes, Some(120));
    assert_eq!(separate.standard.idle_timeout_in_minutes, Some(30));
    assert_eq!(separate.sso.length_in_minutes, Some(480));
    assert_eq!(separate.sso.idle_timeout_in_minutes, Some(60));

    // In-memory governance router exercises empty body, idle-only, both, and invalid body.
    let ids = Identities::new();
    let admin_uid = Uuid::new_v4().to_string();
    let admin = ids.session_of(&admin_uid, true)?;
    let mem_state = Arc::new(GovernanceApiState {
        is_billing_enabled: false,
        license: make_license(true)?,
        internal_service_secret: String::new(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: Arc::new(AuditLogRecorder::default()),
        teams: RwLock::new(HashMap::new()),
        active_sessions: RwLock::new(BTreeMap::new()),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    });
    mem_state
        .active_sessions
        .write()
        .insert(admin_uid.clone(), 45);
    mem_state
        .active_sessions
        .write()
        .insert("other-user".to_string(), 10);
    let mem_router = build_governance_api_router(mem_state, ids.auth());
    let (st, v) = send_raw(&mem_router, "/session-length/preview", &[admin], Vec::new()).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 0, "includesYou": false }));
    let (st, v) = send_raw(
        &mem_router,
        "/session-length/preview",
        &[admin],
        br#"{"sessionIdleTimeoutInMinutes":30}"#.to_vec(),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 1, "includesYou": true }));
    let (st, v) = send_raw(
        &mem_router,
        "/session-length/preview",
        &[admin],
        br#"{"sessionLengthInMinutes":120,"sessionIdleTimeoutInMinutes":30}"#.to_vec(),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 1, "includesYou": true }));
    let (st, v) = send_raw(
        &mem_router,
        "/session-length/preview",
        &[admin],
        br#"{"sessionLengthInMinutes":5}"#.to_vec(),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], SESSION_LENGTH_PROBLEM);

    // 2. Live PostgreSQL DB-clock preview with standard, SSO, idle, revoked, and expired sessions.
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (ch, _cap, ch_handle) = start_mock_clickhouse().await?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));

    let u_std_old = Uuid::new_v4();
    let u_std_idle = Uuid::new_v4();
    let u_sso_old = Uuid::new_v4();
    let u_admin = Uuid::new_v4();
    for (uid, email, slug, is_ma) in [
        (u_std_old, "stdold@sl.test", "stdold", false),
        (u_std_idle, "stdidle@sl.test", "stdidle", false),
        (u_sso_old, "ssoold@sl.test", "ssoold", false),
        (u_admin, "admin@sl.test", "admin-sl", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .bind(is_ma)
        .execute(&pool)
        .await?;
    }

    let admin_sess_id = Uuid::new_v4();
    // Standard old (created 120m ago, active 5m ago)
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "additionalInfo")
           VALUES ($1, 1, NOW() - INTERVAL '120 minutes', NOW() - INTERVAL '5 minutes', $2, 'rt-1', NOW() + INTERVAL '24 hours', '{"isGlobalLogin":true}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(u_std_old)
    .execute(&pool)
    .await?;
    // Standard idle (created 40m ago, lastActiveAt 35m ago)
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "additionalInfo")
           VALUES ($1, 1, NOW() - INTERVAL '40 minutes', NOW() - INTERVAL '35 minutes', $2, 'rt-2', NOW() + INTERVAL '24 hours', NULL)"#,
    )
    .bind(Uuid::new_v4())
    .bind(u_std_idle)
    .execute(&pool)
    .await?;
    // SSO old (created 90m ago, active 2m ago, isGlobalLogin = false)
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "additionalInfo")
           VALUES ($1, 1, NOW() - INTERVAL '90 minutes', NOW() - INTERVAL '2 minutes', $2, 'rt-3', NOW() + INTERVAL '24 hours', '{"isGlobalLogin":false}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(u_sso_old)
    .execute(&pool)
    .await?;
    // Admin session (created 100m ago, active 1m ago)
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "additionalInfo")
           VALUES ($1, 1, NOW() - INTERVAL '100 minutes', NOW() - INTERVAL '1 minute', $2, 'rt-4', NOW() + INTERVAL '24 hours', '{"isGlobalLogin":true}'::jsonb)"#,
    )
    .bind(admin_sess_id)
    .bind(u_admin)
    .execute(&pool)
    .await?;
    // Revoked session and expired refresh token session (must never be counted)
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, NOW() - INTERVAL '300 minutes', $2, 'rt-rev', NOW() + INTERVAL '24 hours', true),
                  ($3, 1, NOW() - INTERVAL '300 minutes', $2, 'rt-exp', NOW() - INTERVAL '1 minute', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(u_std_old)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license(true)?,
        internal_service_secret: String::new(),
        store: Arc::clone(&store),
    });
    let app = build_pg_session_length_router(state, ids.auth());
    let ma_header = ids.session_of(&u_admin.to_string(), true)?;

    // Empty body -> 0 signed out, includesYou = false!
    let (st, v) = send_raw(&app, "/session-length/preview", &[ma_header], Vec::new()).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 0, "includesYou": false }));

    // All five nullable columns (like Admin Dashboard sends when clearing defaults) -> 0 signed out!
    let (st, v) = send_raw(
        &app,
        "/session-length/preview",
        &[ma_header],
        serde_json::to_vec(&json!({
            "sessionLengthInMinutes": null,
            "sessionIdleTimeoutInMinutes": null,
            "useSeparateSsoSessionLengths": false,
            "ssoSessionLengthInMinutes": null,
            "ssoSessionIdleTimeoutInMinutes": null
        }))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 0, "includesYou": false }));

    // Idle-only preview (30m) -> signs out u_std_idle only (includesYou = false)!
    let (st, v) = send_raw(
        &app,
        "/session-length/preview",
        &[ma_header],
        serde_json::to_vec(&json!({
            "sessionLengthInMinutes": null,
            "sessionIdleTimeoutInMinutes": 30,
            "useSeparateSsoSessionLengths": false,
            "ssoSessionLengthInMinutes": null,
            "ssoSessionIdleTimeoutInMinutes": null
        }))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 1, "includesYou": false }));

    // Separate SSO-only rule (ssoSessionLengthInMinutes: 60) -> signs out u_sso_old only!
    let (st, v) = send_raw(
        &app,
        "/session-length/preview",
        &[ma_header],
        serde_json::to_vec(&json!({
            "sessionLengthInMinutes": null,
            "sessionIdleTimeoutInMinutes": null,
            "useSeparateSsoSessionLengths": true,
            "ssoSessionLengthInMinutes": 60,
            "ssoSessionIdleTimeoutInMinutes": null
        }))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 1, "includesYou": false }));

    // Standard length 95m with separate SSO 240m -> signs out u_std_old (120m) and u_admin (100m), leaves u_sso_old (90m)!
    let ma_with_sid =
        ids.session_with_id(&u_admin.to_string(), &admin_sess_id.to_string(), true)?;
    let (st, v) = send_raw(
        &app,
        "/session-length/preview",
        &[ma_with_sid],
        serde_json::to_vec(&json!({
            "sessionLengthInMinutes": 95,
            "sessionIdleTimeoutInMinutes": null,
            "useSeparateSsoSessionLengths": true,
            "ssoSessionLengthInMinutes": 240,
            "ssoSessionIdleTimeoutInMinutes": null
        }))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({ "peopleSignedOut": 2, "includesYou": true }));

    // Legacy convenience helper `preview_session_length` delegates to the DB-clock query:
    let (legacy_cnt, legacy_you) = store
        .preview_session_length(95, &u_admin.to_string(), Utc::now())
        .await?;
    assert!(legacy_cnt >= 2 && legacy_you);

    // Exact sessionId matching via store helper:
    let (cnt, inc_yes) = store
        .preview_session_length_with_lengths(
            &SessionLengths {
                standard: SessionLengthRule {
                    length_in_minutes: Some(95),
                    idle_timeout_in_minutes: None,
                },
                sso: SessionLengthRule {
                    length_in_minutes: Some(240),
                    idle_timeout_in_minutes: None,
                },
            },
            Some(admin_sess_id),
            None,
        )
        .await?;
    assert_eq!((cnt, inc_yes), (2, true));
    let (cnt2, inc_no) = store
        .preview_session_length_with_lengths(
            &SessionLengths {
                standard: SessionLengthRule {
                    length_in_minutes: Some(95),
                    idle_timeout_in_minutes: None,
                },
                sso: SessionLengthRule {
                    length_in_minutes: Some(240),
                    idle_timeout_in_minutes: None,
                },
            },
            None,
            None,
        )
        .await?;
    assert_eq!((cnt2, inc_no), (2, false));

    // Invalid column bounds -> 400 with exact Node error message:
    for (body, expected) in [
        (
            json!({ "sessionLengthInMinutes": 10 }),
            SESSION_LENGTH_PROBLEM,
        ),
        (
            json!({ "sessionIdleTimeoutInMinutes": 99_999 }),
            SESSION_IDLE_TIMEOUT_PROBLEM,
        ),
        (
            json!({ "useSeparateSsoSessionLengths": 1 }),
            SEPARATE_SSO_SESSION_LENGTHS_PROBLEM,
        ),
    ] {
        let (st, v) = send_raw(
            &app,
            "/session-length/preview",
            &[ma_header],
            serde_json::to_vec(&body)?,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], expected);
    }

    ch_handle.abort();
    Ok(())
}

#[tokio::test]
async fn audit_log_enrichment_redaction_project_hook_and_sso_session_timeout() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (ch, captured, ch_handle) = start_mock_clickhouse().await?;
    let now = Utc::now();
    let license = make_license(true)?;
    let recorder = Arc::new(PgAuditLogRecorder::new(
        pool.clone(),
        ch.clone(),
        Arc::clone(&license),
        false,
    ));

    // 1. Unit tests for resolve_audit_resource_metadata & build_redacted_audit_changes:
    let (rt_unk, rn_unk, root_t_unk, root_id_unk) =
        resolve_audit_resource_metadata(None, "UnknownTable", "rec-1", None);
    assert_eq!(
        (rt_unk, rn_unk, root_t_unk, root_id_unk),
        (
            "UnknownTable".into(),
            None,
            "UnknownTable".into(),
            "rec-1".into()
        )
    );
    let mut secret_map = Map::new();
    secret_map.insert("_id".into(), json!("id-1"));
    secret_map.insert("name".into(), json!("My SCIM"));
    secret_map.insert("bearerToken".into(), json!("plain-secret-token"));
    secret_map.insert(
        "nested".into(),
        json!({
            "ok": "keep",
            "apiKey": "k-123",
            "emptySecret": null,
            "arr": [{"password": "pw", "label": "safe"}]
        }),
    );
    secret_map.insert("nullField".into(), Value::Null);
    let scim_table = find_table("ProjectSCIM");
    let scim_changes = build_redacted_audit_changes("Create", scim_table, None, Some(&secret_map));
    // ProjectSCIM.bearerToken has read: [] -> omitted completely from audit changes.
    assert!(scim_changes.iter().all(|c| c["field"] != "bearerToken"));
    // Readable encrypted/secret column (ProjectSmtpConfig.password) -> recorded as [REDACTED].
    let mut smtp_map = Map::new();
    smtp_map.insert("name".into(), json!("Mail"));
    smtp_map.insert("password".into(), json!("super-secret-smtp-pw"));
    smtp_map.insert("nested".into(), secret_map["nested"].clone());
    smtp_map.insert("nullField".into(), Value::Null);
    let smtp_table = find_table("ProjectSmtpConfig");
    let create_changes = build_redacted_audit_changes("Create", smtp_table, None, Some(&smtp_map));
    let pw_entry = create_changes
        .iter()
        .find(|c| c["field"] == "password")
        .ok_or("missing password change")?;
    assert_eq!(pw_entry["newValue"], AUDIT_LOG_REDACTED_VALUE);
    let nested_entry = create_changes
        .iter()
        .find(|c| c["field"] == "nested")
        .ok_or("missing nested change")?;
    assert_eq!(nested_entry["newValue"]["ok"], "keep");
    assert_eq!(nested_entry["newValue"]["apiKey"], AUDIT_LOG_REDACTED_VALUE);
    assert!(nested_entry["newValue"]["emptySecret"].is_null());
    assert_eq!(
        nested_entry["newValue"]["arr"][0]["password"],
        AUDIT_LOG_REDACTED_VALUE
    );
    assert_eq!(nested_entry["newValue"]["arr"][0]["label"], "safe");

    // 2. PgAuditProjectHook immediate cache invalidation when Project.enableAuditLogs toggles!
    let cell = Arc::new(PgAuditRecorderCell::default());
    assert!(format!("{cell:?}").contains("false"));
    let mut reg = PgHookRegistry::new();
    register_governance_model_hooks(&mut reg, Arc::clone(&cell))?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reg,
            ..PgServiceConfig::default()
        },
    );

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "enableAuditLogs", "auditLogsRetentionInDays")
           VALUES ($1, 1, 'HookProj', 'hook-proj', false, 30)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Owner One', 'owner@auditw2.test', 'owner-w2')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Exercise hook before cell is populated (no-op) then bind recorder.
    let proj_table = find_table(PROJECT_TABLE).ok_or("Project table")?;
    let mut q_proj = Map::new();
    q_proj.insert("_id".into(), json!(project_id.to_string()));
    let mut u_noop = Map::new();
    u_noop.insert("name".into(), json!("HookProjA"));
    svc.update_by(
        proj_table,
        UpdateBy::new(q_proj.clone(), u_noop, InteractionProps::root()),
    )
    .await?;

    cell.set(Arc::clone(&recorder));
    assert!(format!("{cell:?}").contains("true"));

    // Create a Label while enableAuditLogs = false -> caches false, returns Ok(false).
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
           VALUES ($1, 1, $2, 'E2E Audited Label', 'e2e-audited-label', '#ff0000')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let label_event = AuditEvent {
        table_name: "Label".into(),
        operation: "create".into(),
        record_id: label_id.to_string(),
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        actor_type: "User".into(),
        actor_id: None,
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
    };
    assert!(!recorder.record_event(&label_event, now).await?);

    // Enable enableAuditLogs via PgService -> PgAuditProjectHook IMMEDIATELY invalidates cache!
    let mut u_enable = Map::new();
    u_enable.insert("enableAuditLogs".into(), json!(true));
    svc.update_by(
        proj_table,
        UpdateBy::new(q_proj.clone(), u_enable, InteractionProps::root()),
    )
    .await?;

    // Next audit event at the EXACT SAME timestamp `now` MUST record immediately!
    assert!(recorder.record_event(&label_event, now).await?);
    let rows = captured.lock().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["resourceType"], "Label");
    assert_eq!(rows[0]["resourceName"], "E2E Audited Label");
    assert_eq!(rows[0]["rootResourceType"], "Label");
    assert_eq!(rows[0]["rootResourceId"], label_id.to_string());
    assert_eq!(rows[0]["userEmail"], "owner@auditw2.test");
    let parsed_changes: Vec<Value> =
        serde_json::from_str(rows[0]["changes"].as_str().ok_or("changes string")?)?;
    assert!(parsed_changes
        .iter()
        .any(|c| c["field"] == "name" && c["newValue"] == "E2E Audited Label"));

    // 3. Update diff with `record_event_with_before` & Delete + child rootResource resolution!
    let mut before_label = Map::new();
    before_label.insert("name".into(), json!("Old Label Name"));
    before_label.insert("color".into(), json!("#ff0000"));
    let update_event = AuditEvent {
        operation: "update".into(),
        ..label_event.clone()
    };
    assert!(
        recorder
            .record_event_with_before(&update_event, Some(&before_label), now)
            .await?
    );
    let delete_event = AuditEvent {
        operation: "delete".into(),
        ..label_event.clone()
    };
    assert!(recorder.record_event(&delete_event, now).await?);

    // Child resource: MonitorStatusTimeline pointing at Monitor -> rootResourceType == "Monitor"!
    let ms_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(ms_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API Monitor', 'api-monitor', 'API', $3)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(ms_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (_id, version, "projectId", "monitorId", "monitorStatusId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, NOW())"#,
    )
    .bind(tl_id)
    .bind(project_id)
    .bind(mon_id)
    .bind(ms_id)
    .execute(&pool)
    .await?;
    let tl_event = AuditEvent {
        table_name: "MonitorStatusTimeline".into(),
        operation: "create".into(),
        record_id: tl_id.to_string(),
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        actor_type: "User".into(),
        actor_id: None,
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
    };
    assert!(recorder.record_event(&tl_event, now).await?);

    let all_rows = captured.lock().clone();
    assert_eq!(all_rows.len(), 4);
    let upd_changes: Vec<Value> =
        serde_json::from_str(all_rows[1]["changes"].as_str().ok_or("upd changes")?)?;
    assert!(upd_changes.iter().any(|c| {
        c["field"] == "name"
            && c["oldValue"] == "Old Label Name"
            && c["newValue"] == "E2E Audited Label"
    }));
    let del_changes: Vec<Value> =
        serde_json::from_str(all_rows[2]["changes"].as_str().ok_or("del changes")?)?;
    assert!(del_changes
        .iter()
        .any(|c| c["field"] == "name" && c["oldValue"] == "E2E Audited Label"));
    assert_eq!(all_rows[3]["resourceType"], "Monitor Status Event");
    assert_eq!(all_rows[3]["rootResourceType"], "Monitor");
    assert_eq!(all_rows[3]["rootResourceId"], mon_id.to_string());

    // 4. end_sessions_that_ran_out honoring standard vs SSO (`isGlobalLogin`) + exact revokedReason!
    let s_std_len = Uuid::new_v4();
    let s_std_idle = Uuid::new_v4();
    let s_sso_live = Uuid::new_v4();
    let s_sso_len = Uuid::new_v4();
    let s_expired = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "deviceName", "additionalInfo")
           VALUES
             ($1, 1, $7, $8, $6, 'rt-std-len', $9, 'StdLenDev', '{"isGlobalLogin":true}'::jsonb),
             ($2, 1, $10, $11, $6, 'rt-std-idle', $9, 'StdIdleDev', '{"isGlobalLogin":true,"reportsActivityWhileInUse":true}'::jsonb),
             ($3, 1, $7, $8, $6, 'rt-sso-live', $9, 'SsoLiveDev', '{"isGlobalLogin":false}'::jsonb),
             ($4, 1, $12, $8, $6, 'rt-sso-len', $9, 'SsoLenDev', '{"isGlobalLogin":false}'::jsonb),
             ($5, 1, $10, $8, $6, 'rt-exp-2', $13, 'ExpDev', NULL)"#,
    )
    .bind(s_std_len)
    .bind(s_std_idle)
    .bind(s_sso_live)
    .bind(s_sso_len)
    .bind(s_expired)
    .bind(user_id)
    .bind(now - ChronoDuration::minutes(90))
    .bind(now - ChronoDuration::minutes(2))
    .bind(now + ChronoDuration::hours(12))
    .bind(now - ChronoDuration::minutes(20))
    .bind(now - ChronoDuration::minutes(65))
    .bind(now - ChronoDuration::minutes(200))
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    let lengths = Some(SessionLengths {
        standard: SessionLengthRule {
            length_in_minutes: Some(60),
            idle_timeout_in_minutes: Some(30),
        },
        sso: SessionLengthRule {
            length_in_minutes: Some(180),
            idle_timeout_in_minutes: Some(60),
        },
    });
    let ended = recorder.end_sessions_that_ran_out(lengths, now).await?;
    assert_eq!(ended, 4);

    for (sid, expected_revoked, expected_reason) in [
        (
            s_std_len,
            true,
            Some(SessionEndReason::LengthReached.revoked_reason()),
        ),
        (
            s_std_idle,
            true,
            Some(SessionEndReason::Inactive.revoked_reason()),
        ),
        (s_sso_live, false, None),
        (
            s_sso_len,
            true,
            Some(SessionEndReason::LengthReached.revoked_reason()),
        ),
        (s_expired, true, Some(SESSION_EXPIRED_REVOKED_REASON)),
    ] {
        let (is_revoked, reason): (bool, Option<String>) = sqlx::query_as(
            r#"SELECT "isRevoked", "revokedReason" FROM "UserSession" WHERE _id = $1"#,
        )
        .bind(sid)
        .fetch_one(&pool)
        .await?;
        assert_eq!(is_revoked, expected_revoked, "session {sid}");
        assert_eq!(reason.as_deref(), expected_reason, "session {sid}");
    }

    // Each end is in the audit log of the person's project: whose session it was, why it ended
    // and when it ran out, which can be before the sweep that noticed.
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let fields_of = |row: &Value| -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
        let changes: Vec<Value> =
            serde_json::from_str(row["changes"].as_str().ok_or("changes string")?)?;
        Ok(changes
            .iter()
            .filter_map(|change| {
                let field = change["field"].as_str()?.to_string();
                Some((field, change["newValue"].as_str()?.to_string()))
            })
            .collect())
    };
    let row_about = |session: Uuid| -> Option<Value> {
        let rows = captured.lock().clone();
        rows.into_iter()
            .find(|row| row["resourceId"] == json!(session.to_string()))
    };
    for (session, reason, ran_out_at) in [
        (
            s_std_len,
            "Session length reached",
            now - ChronoDuration::minutes(30),
        ),
        (
            s_std_idle,
            "Idle timeout reached",
            now - ChronoDuration::minutes(35),
        ),
        (
            s_expired,
            "Not used for 30 days",
            now - ChronoDuration::minutes(1),
        ),
    ] {
        let row = row_about(session).ok_or("no entry about the session")?;
        assert_eq!(row["action"], "SessionTimeout");
        assert_eq!(row["resourceType"], "User Session");
        assert_eq!(row["resourceName"], "Unknown device");
        assert_eq!(row["rootResourceType"], "User");
        assert_eq!(row["rootResourceId"], json!(user_id.to_string()));
        assert_eq!(row["userEmail"], "owner@auditw2.test");
        let fields = fields_of(&row)?;
        assert_eq!(fields.get("reason").map(String::as_str), Some(reason));
        assert_eq!(fields.get("endedAt"), Some(&iso(ran_out_at)), "{reason}");
    }
    assert!(row_about(s_sso_live).is_none());

    // What core hands the recorder: a person's sign-in, in their project without the name of
    // another project's provider; and a status page reader's, in the status page's project alone,
    // by the address they sign in with.
    let (signed_in, reader_out) = (Uuid::new_v4(), Uuid::new_v4());
    let status_page = Uuid::new_v4();
    let events = || {
        vec![
            SessionAuditEvent {
                sign_in_method: Some("SAML single sign-on".to_string()),
                sso_provider: Some("Okta".to_string()),
                sso_project_id: Some(Uuid::new_v4()),
                device: Some("Chrome 130 on macOS".to_string()),
                ..SessionAuditEvent::new(
                    SessionAuditAction::SignIn,
                    signed_in,
                    SessionOwner::User { user_id },
                )
            },
            SessionAuditEvent {
                reason: Some("Signed out".to_string()),
                ..SessionAuditEvent::new(
                    SessionAuditAction::SignOut,
                    reader_out,
                    SessionOwner::StatusPageReader {
                        project_id,
                        status_page_id: status_page,
                        email: Some("reader@example.com".to_string()),
                    },
                )
            },
        ]
    };
    recorder.record_session_events(events()).await;
    let row = row_about(signed_in).ok_or("no entry about the sign-in")?;
    assert_eq!(row["action"], "SignIn");
    assert_eq!(row["resourceName"], "Chrome 130 on macOS");
    let fields = fields_of(&row)?;
    assert_eq!(
        fields.get("signInMethod").map(String::as_str),
        Some("SAML single sign-on")
    );
    assert!(!fields.contains_key("ssoProvider"), "{fields:?}");
    let row = row_about(reader_out).ok_or("no entry about the reader")?;
    assert_eq!(row["action"], "SignOut");
    assert_eq!(row["resourceType"], "Status Page Private User Session");
    assert_eq!(row["rootResourceType"], "Status Page");
    assert_eq!(row["rootResourceId"], json!(status_page.to_string()));
    assert_eq!(row["userEmail"], "reader@example.com");
    assert_eq!(row["userType"], "StatusPagePrivateUser");
    assert_eq!(row["userId"], Value::Null);

    // An entry that cannot be written never fails the sign-in it is about.
    let before = captured.lock().len();
    let away = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    PgAuditLogRecorder::new(away, ch.clone(), make_license(true)?, false)
        .record_session_events(events())
        .await;
    assert_eq!(captured.lock().len(), before);

    // Exercise PgAuditProjectHook::on_delete_success on a second project.
    let p_del = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'DelProj', 'del-proj')"#,
    )
    .bind(p_del)
    .execute(&pool)
    .await?;
    let mut q_del = Map::new();
    q_del.insert("_id".into(), json!(p_del.to_string()));
    let mut del_by = DeleteBy::new(q_del, InteractionProps::root());
    del_by.limit = 1;
    let _ = svc.delete_by(proj_table, del_by).await?;

    // Cover display_name_column + unreadable/redacted name skipping + non-UUID record_id snapshot fallback.
    let lic_table = find_table("EnterpriseLicense").ok_or("missing EnterpriseLicense")?;
    let mut lic_row = Map::new();
    lic_row.insert("companyName".into(), json!("HiddenCo"));
    let (lic_rt, lic_rn, _, _) = resolve_audit_resource_metadata(
        Some(lic_table),
        "EnterpriseLicense",
        "id-1",
        Some(&lic_row),
    );
    assert_eq!(lic_rt, "Enterprise License");
    assert_eq!(lic_rn, None);

    let ai_table = find_table("AIAgent").ok_or("missing AIAgent")?;
    let mut ai_row = Map::new();
    ai_row.insert("key".into(), json!("super-secret-agent-key"));
    let (_, ai_rn, _, _) =
        resolve_audit_resource_metadata(Some(ai_table), "AIAgent", "id-2", Some(&ai_row));
    assert_eq!(ai_rn, None);

    // Non-UUID record_id triggers snapshot-skip branch cleanly while still recording audit log.
    assert!(
        recorder
            .record_event(
                &AuditEvent {
                    table_name: "Monitor".to_string(),
                    operation: "create".to_string(),
                    record_id: "not-a-uuid".to_string(),
                    tenant_id: Some(project_id.to_string()),
                    user_id: None,
                    actor_type: "User".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                now,
            )
            .await?
    );

    ch_handle.abort();
    Ok(())
}
